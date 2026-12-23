//! Workspace terminal sessions driven through a platform PTY backend.
//!
//! A session owns one child process tree, its stdin, its resize handle and a bounded replay buffer.
//! Output is coalesced into frames so a chatty child never pushes more than 64 KiB per frame and a
//! stalled consumer never blocks the reader. Only a `running` session counts against the configured
//! cap; an `exited` session keeps its replay buffer until it is closed, purged with its workspace,
//! reaches its retention limit or is evicted by age.

use braid_core::sync::MutexRecovery;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use braid_core::ports::{PortError, QuickActionRunnerPort, QuickActionSpawnRequest};
use braid_protocol::domain::QuickActionCommand;
use braid_protocol::http::{PtySessionInfo, PtySessionStatus, PtySessionsResponse};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use rand::RngCore;
use tokio::sync::{mpsc, oneshot};

use crate::coalescer::{OutputSink, coalesce, raw_channel};
use crate::error::PtyError;

/// Smallest accepted terminal width in cells.
const MIN_COLS: u16 = 1;
/// Largest accepted terminal width in cells.
const MAX_COLS: u16 = 500;
/// Smallest accepted terminal height in rows.
const MIN_ROWS: u16 = 1;
/// Largest accepted terminal height in rows.
const MAX_ROWS: u16 = 200;
/// Terminal size a Quick Action run and an omitted create default to.
const DEFAULT_COLS: u16 = 80;
const DEFAULT_ROWS: u16 = 24;
/// Chunk size a session reader pulls from the terminal.
const READ_CHUNK: usize = 8 * 1024;
/// Random bytes behind a session identifier, giving 128 bits of unguessable entropy.
const SESSION_ID_BYTES: usize = 16;

/// Time a terminated process group gets to exit after `SIGTERM` before `SIGKILL` follows.
#[cfg(unix)]
const TERMINATION_GRACE: Duration = Duration::from_millis(250);
/// Polling interval while waiting for a signaled process group to disappear.
#[cfg(unix)]
const TERMINATION_POLL: Duration = Duration::from_millis(10);

/// Retention policy for a [`PtyManager`].
#[derive(Clone, Debug)]
pub struct PtyManagerConfig {
    /// Sessions allowed to be `running` at the same time, across every workspace.
    pub max_sessions: usize,
    /// How long an `exited` session keeps its replay buffer.
    pub exited_ttl: Duration,
    /// How many `exited` replay buffers survive, oldest evicted first.
    pub exited_capacity: usize,
    /// Proxy environment overlaid on every terminal and Quick Action child.
    pub proxy_env: braid_core::proxy::ProxyEnv,
}

impl Default for PtyManagerConfig {
    fn default() -> Self {
        Self {
            max_sessions: 8,
            exited_ttl: Duration::from_secs(300),
            exited_capacity: 32,
            proxy_env: braid_core::proxy::ProxyEnv::default(),
        }
    }
}

/// A live view of one session: retained backlog, future frames and the exit code once known.
#[derive(Debug)]
pub struct PtyAttachment {
    /// Output produced before the attachment.
    pub backlog: Vec<u8>,
    /// Coalesced output produced after the attachment; closes once the child exits.
    pub output: mpsc::Receiver<Vec<u8>>,
    /// The child's exit code when the session already exited.
    pub exit_code: Option<i32>,
}

/// Observable state of a session.
#[derive(Clone, Copy, Debug)]
struct SessionState {
    status: PtySessionStatus,
    exit_code: Option<i32>,
    exited_at: Option<Instant>,
}

/// One terminal session and the handles that keep its child alive.
struct PtySession {
    id: String,
    workspace_id: String,
    seq: u64,
    /// Process id of the spawned child, recorded so termination can signal its whole group.
    pid: Option<i32>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    killer: Mutex<Option<Box<dyn ChildKiller + Send + Sync>>>,
    sink: Arc<OutputSink>,
    state: Mutex<SessionState>,
}

impl PtySession {
    fn is_running(&self) -> bool {
        lock(&self.state).status == PtySessionStatus::Running
    }

    fn info(&self) -> PtySessionInfo {
        let state = lock(&self.state);
        PtySessionInfo {
            session_id: self.id.clone(),
            status: state.status,
            exit_code: state.exit_code,
        }
    }

    fn exit_code(&self) -> Option<i32> {
        lock(&self.state).exit_code
    }

    /// Record the child's exit, releasing the quota slot and closing the live attachment.
    ///
    /// The replay buffer stays intact so a late attach still receives the retained output.
    fn mark_exited(&self, exit_code: Option<i32>) {
        {
            let mut state = lock(&self.state);
            if state.status == PtySessionStatus::Running {
                state.status = PtySessionStatus::Exited;
                state.exit_code = exit_code;
                state.exited_at = Some(Instant::now());
            }
        }
        self.sink.unsubscribe();
    }

    fn expired(&self, now: Instant, ttl: Duration) -> bool {
        match lock(&self.state).exited_at {
            Some(exited_at) => now.saturating_duration_since(exited_at) >= ttl,
            None => false,
        }
    }

    /// Kill the child's process tree, close both terminal handles and mark the session exited.
    ///
    /// A terminal shell often starts background jobs; killing only the shell would orphan them.
    /// An interactive shell enables job control, so a background job may leave the shell's process
    /// group while staying in the session `setsid` gave the shell. The group and the session are
    /// therefore signalled together, given a short grace window and only then killed forcefully,
    /// while a child that never became its own group or session falls back to `killer.kill()`.
    ///
    /// The tree sweep only runs while the session is still running: an exited child has already been
    /// reaped, so its recorded pid may since have been reused by an unrelated group or session.
    fn terminate(&self) {
        #[cfg(unix)]
        if self.is_running()
            && let Some(pid) = self.pid
        {
            terminate_child_tree(pid);
        }
        if let Some(killer) = lock(&self.killer).as_mut()
            && let Err(error) = killer.kill()
        {
            tracing::debug!(session_id = %self.id, %error, "terminal child already gone");
        }
        lock(&self.killer).take();
        lock(&self.writer).take();
        lock(&self.master).take();
        self.mark_exited(None);
    }
}

/// Workspace terminal sessions with explicit `running` and `exited` states.
pub struct PtyManager {
    config: PtyManagerConfig,
    sessions: Mutex<HashMap<String, Arc<PtySession>>>,
    next_seq: AtomicU64,
}

impl PtyManager {
    /// Build a manager with the given retention and concurrency policy.
    pub fn new(config: PtyManagerConfig) -> Self {
        Self {
            config,
            sessions: Mutex::new(HashMap::new()),
            next_seq: AtomicU64::new(0),
        }
    }

    /// Spawn a shell session in the workspace directory.
    pub async fn create_session(
        &self,
        workspace_id: &str,
        worktree_path: &Path,
        cols: u16,
        rows: u16,
    ) -> Result<PtySessionInfo, PtyError> {
        validate_size(cols, rows)?;
        require_directory(worktree_path)?;
        let mut builder = CommandBuilder::new(shell_program());
        builder.cwd(worktree_path);
        builder.env("TERM", "xterm-256color");
        self.apply_proxy_env(&mut builder);
        self.spawn(workspace_id, cols, rows, builder).await
    }

    fn apply_proxy_env(&self, builder: &mut CommandBuilder) {
        for (key, value) in self.config.proxy_env.entries() {
            builder.env(key, value);
        }
    }

    /// Sessions the workspace currently owns, running and exited alike.
    pub async fn list_sessions(&self, workspace_id: &str) -> PtySessionsResponse {
        let mut sessions = lock(&self.sessions);
        self.prune(&mut sessions);
        let mut infos: Vec<(u64, PtySessionInfo)> = sessions
            .values()
            .filter(|session| session.workspace_id == workspace_id)
            .map(|session| (session.seq, session.info()))
            .collect();
        infos.sort_by_key(|(seq, _)| *seq);
        PtySessionsResponse {
            sessions: infos.into_iter().map(|(_, info)| info).collect(),
        }
    }

    /// Attach to a session, replaying its retained backlog first.
    pub async fn attach(&self, session_id: &str) -> Result<PtyAttachment, PtyError> {
        let session = self.session(session_id)?;
        self.attach_session(&session)
    }

    /// Attach to a session only when `workspace_id` owns it.
    ///
    /// A mismatched workspace is answered exactly like an unknown session so one workspace cannot
    /// probe another workspace's identifiers or steal its terminal stream.
    pub async fn attach_in_workspace(
        &self,
        workspace_id: &str,
        session_id: &str,
    ) -> Result<PtyAttachment, PtyError> {
        let session = self.session(session_id)?;
        if session.workspace_id != workspace_id {
            return Err(unknown_session(session_id));
        }
        self.attach_session(&session)
    }

    /// Subscribe to one already-authorized session, replaying its retained backlog.
    fn attach_session(&self, session: &PtySession) -> Result<PtyAttachment, PtyError> {
        let output = session.sink.subscribe();
        let mut exit_code = None;
        if !session.is_running() {
            session.sink.unsubscribe();
            exit_code = session.exit_code();
        }
        Ok(PtyAttachment {
            backlog: session.sink.backlog(),
            output,
            exit_code,
        })
    }

    /// The workspace that owns `session_id`, when the session is still retained.
    pub async fn workspace_of(&self, session_id: &str) -> Option<String> {
        self.session(session_id)
            .ok()
            .map(|session| session.workspace_id.clone())
    }

    /// Write operator input to the child's terminal.
    pub async fn write_input(&self, session_id: &str, input: &[u8]) -> Result<(), PtyError> {
        let session = self.session(session_id)?;
        if !session.is_running() {
            return Err(PtyError::invalid_state(format!(
                "session {session_id} has exited"
            )));
        }
        let mut writer = lock(&session.writer);
        let writer = writer
            .as_mut()
            .ok_or_else(|| PtyError::invalid_state(format!("session {session_id} is closed")))?;
        writer
            .write_all(input)
            .and_then(|()| writer.flush())
            .map_err(|error| {
                PtyError::invalid_state(format!("write to session {session_id}: {error}"))
            })
    }

    /// Resize the child's terminal.
    pub async fn resize_session(
        &self,
        session_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), PtyError> {
        validate_size(cols, rows)?;
        let session = self.session(session_id)?;
        if !session.is_running() {
            return Err(PtyError::invalid_state(format!(
                "session {session_id} has exited"
            )));
        }
        let master = lock(&session.master);
        let master = master
            .as_ref()
            .ok_or_else(|| PtyError::invalid_state(format!("session {session_id} is closed")))?;
        master.resize(size(cols, rows)).map_err(|error| {
            PtyError::invalid_state(format!("resize session {session_id}: {error}"))
        })
    }

    /// Terminate one session's child tree and forget it.
    pub async fn close_session(&self, session_id: &str) -> Result<(), PtyError> {
        self.close_session_in_scope(None, session_id).await
    }

    /// Terminate one session's child tree only when `workspace_id` owns it.
    pub async fn close_session_in_workspace(
        &self,
        workspace_id: &str,
        session_id: &str,
    ) -> Result<(), PtyError> {
        self.close_session_in_scope(Some(workspace_id), session_id)
            .await
    }

    async fn close_session_in_scope(
        &self,
        workspace_id: Option<&str>,
        session_id: &str,
    ) -> Result<(), PtyError> {
        let session = {
            let mut sessions = lock(&self.sessions);
            self.prune(&mut sessions);
            match workspace_id {
                Some(workspace_id)
                    if sessions
                        .get(session_id)
                        .is_some_and(|session| session.workspace_id != workspace_id) =>
                {
                    return Err(unknown_session(session_id));
                }
                _ => sessions.remove(session_id),
            }
        };
        let session = session.ok_or_else(|| unknown_session(session_id))?;
        session.terminate();
        tracing::debug!(session_id, "closed terminal session");
        Ok(())
    }

    /// Terminate every child and clear the manager.
    pub async fn shutdown(&self) {
        let drained: Vec<Arc<PtySession>> = {
            let mut sessions = lock(&self.sessions);
            sessions.drain().map(|(_, session)| session).collect()
        };
        for session in drained {
            session.terminate();
        }
    }

    /// Run a workspace Quick Action and return its session identifier.
    async fn spawn_action_session(
        &self,
        request: QuickActionSpawnRequest,
    ) -> Result<String, PtyError> {
        require_directory(&request.worktree_path)?;
        let mut builder = CommandBuilder::new(shell_program());
        builder.arg("-c");
        builder.arg(action_script(&request.commands, &request.worktree_path));
        builder.cwd(&request.worktree_path);
        builder.env("TERM", "xterm-256color");
        self.apply_proxy_env(&mut builder);
        let info = self
            .spawn(&request.workspace_id, DEFAULT_COLS, DEFAULT_ROWS, builder)
            .await?;
        tracing::debug!(
            workspace_id = %request.workspace_id,
            action_id = %request.action_id,
            session_id = %info.session_id,
            "started quick action session"
        );
        Ok(info.session_id)
    }

    /// Open a terminal, spawn the prepared command and start its reader, waiter and coalescer.
    async fn spawn(
        &self,
        workspace_id: &str,
        cols: u16,
        rows: u16,
        command: CommandBuilder,
    ) -> Result<PtySessionInfo, PtyError> {
        let mut sessions = lock(&self.sessions);
        self.prune(&mut sessions);
        let running = sessions
            .values()
            .filter(|session| session.is_running())
            .count();
        if running >= self.config.max_sessions {
            return Err(PtyError::quota_exceeded(format!(
                "{} running terminal sessions already reached the limit of {}",
                running, self.config.max_sessions
            )));
        }

        let pair = native_pty_system()
            .openpty(size(cols, rows))
            .map_err(|error| PtyError::internal(format!("open terminal: {error}")))?;
        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|error| PtyError::internal(format!("spawn terminal command: {error}")))?;
        drop(pair.slave);
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|error| PtyError::internal(format!("read terminal: {error}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|error| PtyError::internal(format!("write terminal: {error}")))?;

        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let mut session_id = random_session_id();
        while sessions.contains_key(&session_id) {
            session_id = random_session_id();
        }
        let session = Arc::new(PtySession {
            id: session_id,
            workspace_id: workspace_id.to_owned(),
            seq,
            pid: child.process_id().map(|pid| pid as i32),
            master: Mutex::new(Some(pair.master)),
            writer: Mutex::new(Some(writer)),
            killer: Mutex::new(Some(child.clone_killer())),
            sink: OutputSink::new(),
            state: Mutex::new(SessionState {
                status: PtySessionStatus::Running,
                exit_code: None,
                exited_at: None,
            }),
        });
        let info = session.info();
        sessions.insert(session.id.clone(), Arc::clone(&session));
        drop(sessions);

        let (raw_sender, raw_receiver) = raw_channel();
        let reader_session = Arc::clone(&session);
        std::thread::spawn(move || {
            read_output(reader, raw_sender);
        });

        let (exit_sender, exit_receiver) = oneshot::channel();
        std::thread::spawn(move || {
            let mut child = child;
            let code = match child.wait() {
                Ok(status) => Some(status.exit_code() as i32),
                Err(error) => {
                    tracing::debug!(%error, "terminal child wait failed");
                    None
                }
            };
            let _ = exit_sender.send(code);
        });

        let sink = Arc::clone(&reader_session.sink);
        tokio::spawn(async move {
            coalesce(raw_receiver, sink).await;
            let exit_code = exit_receiver.await.ok().flatten();
            reader_session.mark_exited(exit_code);
        });

        Ok(info)
    }

    /// Look up a session after retiring expired replay buffers.
    fn session(&self, session_id: &str) -> Result<Arc<PtySession>, PtyError> {
        let mut sessions = lock(&self.sessions);
        self.prune(&mut sessions);
        sessions
            .get(session_id)
            .cloned()
            .ok_or_else(|| unknown_session(session_id))
    }

    /// Retire expired replay buffers and keep the exited set within its capacity.
    ///
    /// The newest exited sessions survive; the oldest lose their buffers first.
    fn prune(&self, sessions: &mut HashMap<String, Arc<PtySession>>) {
        let now = Instant::now();
        sessions.retain(|_, session| !session.expired(now, self.config.exited_ttl));

        let mut exited: Vec<(u64, String)> = sessions
            .values()
            .filter(|session| !session.is_running())
            .map(|session| (session.seq, session.id.clone()))
            .collect();
        if exited.len() <= self.config.exited_capacity {
            return;
        }
        exited.sort_by_key(|(seq, _)| *seq);
        let evicted = exited.len() - self.config.exited_capacity;
        for (_, session_id) in exited.into_iter().take(evicted) {
            if let Some(session) = sessions.remove(&session_id) {
                session.terminate();
            }
        }
    }
}

#[async_trait]
impl QuickActionRunnerPort for PtyManager {
    async fn spawn_action(&self, request: QuickActionSpawnRequest) -> Result<String, PortError> {
        self.spawn_action_session(request)
            .await
            .map_err(PortError::from)
    }

    async fn close_session(&self, session_id: &str) -> Result<(), PortError> {
        PtyManager::close_session(self, session_id)
            .await
            .map_err(PortError::from)
    }

    async fn has_running_pty(&self, workspace_id: &str) -> Result<bool, PortError> {
        let mut sessions = lock(&self.sessions);
        self.prune(&mut sessions);
        Ok(sessions
            .values()
            .any(|session| session.workspace_id == workspace_id && session.is_running()))
    }

    async fn purge_exited_for_workspace(&self, workspace_id: &str) -> Result<(), PortError> {
        let mut sessions = lock(&self.sessions);
        self.prune(&mut sessions);
        let purged: Vec<Arc<PtySession>> = sessions
            .values()
            .filter(|session| session.workspace_id == workspace_id && !session.is_running())
            .cloned()
            .collect();
        for session in purged {
            sessions.remove(&session.id);
            session.terminate();
        }
        Ok(())
    }
}

/// Lock a mutex while treating a poisoned lock as still usable.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock_or_recover()
}

/// Reject a terminal size outside the accepted range.
fn validate_size(cols: u16, rows: u16) -> Result<(), PtyError> {
    if !(MIN_COLS..=MAX_COLS).contains(&cols) {
        return Err(PtyError::validation(format!(
            "terminal width {cols} is outside {MIN_COLS}..={MAX_COLS}"
        )));
    }
    if !(MIN_ROWS..=MAX_ROWS).contains(&rows) {
        return Err(PtyError::validation(format!(
            "terminal height {rows} is outside {MIN_ROWS}..={MAX_ROWS}"
        )));
    }
    Ok(())
}

fn require_directory(path: &Path) -> Result<(), PtyError> {
    if path.is_dir() {
        Ok(())
    } else {
        Err(PtyError::validation(format!(
            "workspace directory {} does not exist",
            path.display()
        )))
    }
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn unknown_session(session_id: &str) -> PtyError {
    PtyError::not_found(format!("terminal session {session_id} does not exist"))
}

/// The shell used for interactive sessions and Quick Actions.
fn shell_program() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| "/bin/sh".to_owned())
}

/// A session identifier carrying 128 bits of randomness as 32 lowercase hex characters.
fn random_session_id() -> String {
    let mut bytes = [0u8; SESSION_ID_BYTES];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// The child's process group, but only when it is a real group other than this host's own.
///
/// Signalling the host's group would kill the process running the host, so an ungrouped child falls
/// back to the single-process killer.
#[cfg(unix)]
fn own_process_group(pid: i32) -> Option<i32> {
    // SAFETY: `getpgid` and `getpgrp` only read process metadata.
    let pgid = unsafe { libc::getpgid(pid) };
    let self_pgid = unsafe { libc::getpgrp() };
    (pgid > 0 && pgid != self_pgid).then_some(pgid)
}

/// Terminate a child and every process left in the terminal session it leads.
#[cfg(unix)]
fn terminate_child_tree(pid: i32) {
    // SAFETY: `getsid` only reads process metadata; session 0 would mean this host's own session.
    let session = unsafe { libc::getsid(pid) };
    let self_session = unsafe { libc::getsid(0) };
    let members = if session == pid && session != self_session {
        session_members(session)
    } else {
        Vec::new()
    };
    let group = own_process_group(pid);

    if let Some(pgid) = group {
        signal_group(pgid, libc::SIGTERM);
    }
    for member in &members {
        signal_process(*member, libc::SIGTERM);
    }

    // The grace window is bounded so a stubborn child cannot delay a close indefinitely.
    let deadline = Instant::now() + TERMINATION_GRACE;
    loop {
        let group_alive = group.is_some_and(process_group_exists);
        let members_alive = members.iter().any(|member| process_exists(*member));
        if (!group_alive && !members_alive) || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(TERMINATION_POLL);
    }

    if let Some(pgid) = group {
        signal_group(pgid, libc::SIGKILL);
    }
    for member in members {
        if process_exists(member) {
            signal_process(member, libc::SIGKILL);
        }
    }
}

/// Processes that still belong to the given session.
#[cfg(unix)]
fn session_members(session: i32) -> Vec<i32> {
    all_process_ids()
        .into_iter()
        // SAFETY: `getsid` only reads process metadata for the given pid.
        .filter(|pid| *pid > 0 && unsafe { libc::getsid(*pid) } == session)
        .collect()
}

/// Pids requested beyond the enumerated count so a process started between the two calls fits.
#[cfg(target_os = "macos")]
const PID_LIST_MARGIN: usize = 128;

/// Every process id visible on this host.
#[cfg(target_os = "macos")]
fn all_process_ids() -> Vec<i32> {
    // `proc_listallpids` reports a pid count while sizing its buffer in bytes. The first call with
    // no buffer returns that count, which sizes the real call; the margin absorbs processes that
    // start in between, and the result is still bounded by the buffer actually filled.
    // SAFETY: a null buffer with a zero size only asks how many pids exist.
    let hint = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let capacity = if hint > 0 { hint as usize } else { 0 };
    let mut pids = vec![0i32; capacity + PID_LIST_MARGIN];
    // SAFETY: the buffer is valid for its declared length and the call only writes into it.
    let written = unsafe {
        libc::proc_listallpids(
            pids.as_mut_ptr().cast(),
            (pids.len() * std::mem::size_of::<i32>()) as libc::c_int,
        )
    };
    if written <= 0 {
        return Vec::new();
    }
    pids.truncate((written as usize).min(pids.len()));
    pids
}

/// Every process id visible on this host.
#[cfg(all(unix, not(target_os = "macos")))]
fn all_process_ids() -> Vec<i32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect()
}

/// Send one signal to a whole process group.
#[cfg(unix)]
fn signal_group(pgid: i32, signal: i32) {
    // SAFETY: a negative pid addresses the group; the call writes only an errno on failure.
    unsafe {
        libc::kill(-pgid, signal);
    }
}

/// Send one signal to a single process.
#[cfg(unix)]
fn signal_process(pid: i32, signal: i32) {
    // SAFETY: the call writes only an errno on failure.
    unsafe {
        libc::kill(pid, signal);
    }
}

/// Whether a process group still has a member, treating a permission error as alive.
#[cfg(unix)]
fn process_group_exists(pgid: i32) -> bool {
    // SAFETY: signal 0 performs only the permission and existence check.
    let signalled = unsafe { libc::kill(-pgid, 0) };
    signalled == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// Whether a process still exists, treating a permission error as alive.
#[cfg(unix)]
fn process_exists(pid: i32) -> bool {
    // SAFETY: signal 0 performs only the permission and existence check.
    let signalled = unsafe { libc::kill(pid, 0) };
    signalled == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// Pump terminal output into the coalescer until the child closes the terminal.
fn read_output(mut reader: Box<dyn Read + Send>, raw: std::sync::mpsc::SyncSender<Vec<u8>>) {
    let mut buffer = vec![0u8; READ_CHUNK];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return,
            Ok(read) => {
                if raw.send(buffer[..read].to_vec()).is_err() {
                    return;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
    }
}

/// Build a shell script that runs every Quick Action command in order.
fn action_script(commands: &[QuickActionCommand], worktree_path: &Path) -> String {
    let mut script = String::from("set -e\n");
    for command in commands {
        let directory = resolve_directory(worktree_path, &command.cwd);
        script.push_str(&format!("cd {} || exit 125\n", shell_quote(&directory)));
        for (key, value) in &command.env {
            // Both halves are quoted: a config-controlled name or value reaches the shell as
            // literal text instead of being parsed as syntax.
            script.push_str(&format!(
                "export {}={}\n",
                shell_quote(key),
                shell_quote(value)
            ));
        }
        script.push_str(&shell_quote(&command.command));
        for argument in &command.args {
            script.push(' ');
            script.push_str(&shell_quote(argument));
        }
        script.push('\n');
    }
    script.push_str("exit 0\n");
    script
}

/// Resolve a command's configured directory against the workspace root.
fn resolve_directory(worktree_path: &Path, cwd: &str) -> String {
    let relative = Path::new(cwd.trim());
    let resolved = if relative.as_os_str().is_empty() || relative == Path::new(".") {
        worktree_path.to_path_buf()
    } else if relative.is_absolute() {
        relative.to_path_buf()
    } else {
        worktree_path.join(relative)
    };
    resolved.to_string_lossy().into_owned()
}

/// Quote one shell word so the script executes it literally.
fn shell_quote(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('\'');
    for character in value.chars() {
        if character == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(character);
        }
    }
    quoted.push('\'');
    quoted
}
