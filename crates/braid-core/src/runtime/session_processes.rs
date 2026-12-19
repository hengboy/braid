//! Stops every process a session spawned, including descendants that outlived their parent.
//!
//! Provider children receive a per-thread environment tag. Every descendant inherits it, so a
//! process that called `setsid`, was started with `nohup` or was reparented to init still carries
//! the tag and stays attributable to the session that started it. Archiving reads the process
//! table, escalates from `SIGTERM` to `SIGKILL` and only succeeds once no tagged process remains.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

/// Environment variable injected into every provider turn for session process attribution.
pub const SESSION_PROCESS_TAG_ENV: &str = "BRAID_SESSION_PROCESS_TAG";

/// Grace period a tagged process gets to exit after `SIGTERM` before `SIGKILL`.
const TERM_GRACE: Duration = Duration::from_secs(2);

/// How long `SIGKILL` survivors are polled before the cleanup reports failure.
const KILL_WAIT: Duration = Duration::from_secs(2);

#[cfg(unix)]
const SIGTERM: i32 = libc::SIGTERM;
#[cfg(unix)]
const SIGKILL: i32 = libc::SIGKILL;
#[cfg(not(unix))]
const SIGTERM: i32 = 15;
#[cfg(not(unix))]
const SIGKILL: i32 = 9;

/// Maximum characters of a process command line carried in diagnostics.
const COMMAND_LIMIT: usize = 240;

/// One process that belongs to a session, as reported in cleanup diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SessionProcess {
    pub pid: u32,
    pub command: String,
}

/// Why a session's processes could not all be confirmed stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionProcessCleanupError {
    /// The OS process table could not be inspected.
    Inspect(String),
    /// These processes were still alive after the kill budget elapsed.
    Surviving(Vec<SessionProcess>),
}

/// Stops every process tagged for `thread_id` and waits until all of them are gone.
///
/// `SIGTERM` is sent first with a bounded grace period, then `SIGKILL` is repeated until a fresh
/// process-table scan finds nothing. Returns the processes that were observed and stopped.
pub async fn stop_thread_processes(
    thread_id: &str,
) -> Result<Vec<SessionProcess>, SessionProcessCleanupError> {
    let tag = format!("{SESSION_PROCESS_TAG_ENV}={thread_id}");
    tokio::task::spawn_blocking(move || stop_blocking(&tag))
        .await
        .map_err(|error| {
            SessionProcessCleanupError::Inspect(format!("process cleanup task: {error}"))
        })?
}

fn stop_blocking(marker: &str) -> Result<Vec<SessionProcess>, SessionProcessCleanupError> {
    let mut observed: BTreeMap<u32, String> = BTreeMap::new();
    let term_deadline = Instant::now() + TERM_GRACE;
    loop {
        let processes = scan_session_processes(marker)
            .map_err(|error| SessionProcessCleanupError::Inspect(error.to_string()))?;
        if processes.is_empty() {
            return Ok(observed
                .into_iter()
                .map(|(pid, command)| SessionProcess { pid, command })
                .collect());
        }
        for process in &processes {
            observed
                .entry(process.pid)
                .or_insert_with(|| process.command.clone());
            signal_pid(process.pid, SIGTERM);
        }
        if Instant::now() >= term_deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let kill_deadline = Instant::now() + KILL_WAIT;
    loop {
        let processes = scan_session_processes(marker)
            .map_err(|error| SessionProcessCleanupError::Inspect(error.to_string()))?;
        if processes.is_empty() {
            return Ok(observed
                .into_iter()
                .map(|(pid, command)| SessionProcess { pid, command })
                .collect());
        }
        for process in &processes {
            observed
                .entry(process.pid)
                .or_insert_with(|| process.command.clone());
            signal_pid(process.pid, SIGKILL);
        }
        if Instant::now() >= kill_deadline {
            return Err(SessionProcessCleanupError::Surviving(processes));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(unix)]
fn signal_pid(pid: u32, signal: i32) {
    if pid <= 1 || pid == std::process::id() {
        return;
    }
    // SAFETY: `kill(2)` only targets one recorded process id with the caller's signal.
    unsafe {
        libc::kill(pid as libc::pid_t, signal);
    }
}

/// One process-table entry read before attribution.
#[cfg(unix)]
#[derive(Debug, Clone)]
struct RawProcess {
    pid: u32,
    ppid: u32,
    pgid: u32,
    command: String,
    tagged: bool,
}

/// Finds every tagged process, every member of a tagged process group and every descendant of
/// one, ignoring zombies.
///
/// Process groups catch platform binaries whose environment the OS hides from other processes:
/// a shell tool command stays in the provider's process group unless it called `setsid`.
#[cfg(unix)]
fn scan_session_processes(marker: &str) -> std::io::Result<Vec<SessionProcess>> {
    let raw = platform::scan_processes(marker)?;
    // Only a tagged group leader owns its process group (the per-turn provider child, or a
    // detached session leader). A tagged child that shares another process's group, such as a
    // bridge turn under the shared sidecar's group, must never pull that group into the cleanup.
    let groups: HashSet<u32> = raw
        .iter()
        .filter(|process| process.tagged && process.pgid == process.pid && process.pgid > 1)
        .map(|process| process.pgid)
        .collect();
    let mut included: HashSet<u32> = raw
        .iter()
        .filter(|process| process.tagged || groups.contains(&process.pgid))
        .map(|process| process.pid)
        .collect();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for process in &raw {
        children.entry(process.ppid).or_default().push(process.pid);
    }
    let mut queue: Vec<u32> = included.iter().copied().collect();
    while let Some(parent) = queue.pop() {
        if let Some(descendants) = children.get(&parent) {
            for &child in descendants {
                if included.insert(child) {
                    queue.push(child);
                }
            }
        }
    }
    let mut matched: Vec<SessionProcess> = raw
        .into_iter()
        .filter(|process| included.contains(&process.pid))
        .map(|process| SessionProcess {
            pid: process.pid,
            command: process.command,
        })
        .collect();
    matched.sort_by_key(|process| process.pid);
    Ok(matched)
}

fn bounded_command(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "unknown process".to_owned();
    }
    let mut bounded: String = trimmed.chars().take(COMMAND_LIMIT).collect();
    if trimmed.chars().count() > COMMAND_LIMIT {
        bounded.push('…');
    }
    bounded
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_void;
    use std::mem::{MaybeUninit, size_of};

    use super::{RawProcess, bounded_command};

    const PROC_PIDTBSDINFO: libc::c_int = 3;
    const SZOMB: u32 = 5;
    const MAXCOMLEN: usize = 16;

    #[repr(C)]
    struct ProcBsdInfo {
        pbi_flags: u32,
        pbi_status: u32,
        pbi_xstatus: u32,
        pbi_pid: u32,
        pbi_ppid: u32,
        pbi_uid: u32,
        pbi_gid: u32,
        pbi_ruid: u32,
        pbi_rgid: u32,
        pbi_svuid: u32,
        pbi_svgid: u32,
        rfu_1: u32,
        pbi_comm: [u8; MAXCOMLEN],
        pbi_name: [u8; 2 * MAXCOMLEN],
        pbi_nfiles: u32,
        pbi_pgid: u32,
        pbi_pjobc: u32,
        e_tdev: u32,
        e_tpgid: u32,
        pbi_nice: i32,
        pbi_start_tvsec: u64,
        pbi_start_tvusec: u64,
    }

    unsafe extern "C" {
        fn proc_listallpids(buffer: *mut c_void, buffersize: libc::c_int) -> libc::c_int;
        fn proc_pidinfo(
            pid: libc::c_int,
            flavor: libc::c_int,
            arg: u64,
            buffer: *mut c_void,
            buffersize: libc::c_int,
        ) -> libc::c_int;
    }

    fn list_pids() -> std::io::Result<Vec<u32>> {
        let mut capacity = 4096usize;
        loop {
            let mut pids = vec![0i32; capacity];
            let bytes = capacity * size_of::<i32>();
            // SAFETY: the buffer is valid for `bytes` and the call only writes pid-sized entries.
            let count = unsafe {
                proc_listallpids(pids.as_mut_ptr().cast::<c_void>(), bytes as libc::c_int)
            };
            if count < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let count = count as usize;
            if count >= capacity {
                capacity = capacity.saturating_mul(2);
                if capacity > 1_048_576 {
                    return Err(std::io::Error::other("process table is unexpectedly large"));
                }
                continue;
            }
            pids.truncate(count);
            return Ok(pids
                .into_iter()
                .filter_map(|pid| u32::try_from(pid).ok().filter(|pid| *pid > 1))
                .collect());
        }
    }

    /// Reads `KERN_PROCARGS2` for `pid`, returning the bounded command and whether its environment
    /// carries `marker`.
    fn read_procargs(pid: u32, marker: &str) -> Option<(String, bool)> {
        let mut mib = [
            libc::CTL_KERN,
            libc::KERN_PROCARGS2,
            libc::c_int::try_from(pid).ok()?,
        ];
        let mut size = 0usize;
        // SAFETY: querying the required buffer size with a null oldp is documented for sysctl.
        let queried = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                std::ptr::null_mut(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if queried != 0 || size < size_of::<libc::c_int>() || size > 4 * 1024 * 1024 {
            return None;
        }
        let mut buffer = vec![0u8; size];
        // SAFETY: the buffer is allocated with the size reported by the size query above.
        let read = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                buffer.as_mut_ptr().cast::<c_void>(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if read != 0 || size < size_of::<libc::c_int>() {
            return None;
        }
        buffer.truncate(size);
        let argc = i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?) as usize;
        let mut cursor = 4usize;
        // Executable path, then zero padding before argv.
        let exec_end = buffer[cursor..].iter().position(|byte| *byte == 0)? + cursor;
        let executable = String::from_utf8_lossy(&buffer[cursor..exec_end]).into_owned();
        cursor = exec_end;
        while cursor < buffer.len() && buffer[cursor] == 0 {
            cursor += 1;
        }
        let mut argv = Vec::new();
        for _ in 0..argc {
            if cursor >= buffer.len() {
                break;
            }
            let end = buffer[cursor..]
                .iter()
                .position(|byte| *byte == 0)
                .map(|offset| cursor + offset)
                .unwrap_or(buffer.len());
            argv.push(String::from_utf8_lossy(&buffer[cursor..end]).into_owned());
            cursor = (end + 1).min(buffer.len());
        }
        let mut tagged = false;
        let marker = marker.as_bytes();
        while cursor < buffer.len() {
            let end = buffer[cursor..]
                .iter()
                .position(|byte| *byte == 0)
                .map(|offset| cursor + offset)
                .unwrap_or(buffer.len());
            let entry = &buffer[cursor..end];
            if entry == marker {
                tagged = true;
            }
            cursor = end + 1;
        }
        let command = if argv.is_empty() {
            executable
        } else {
            argv.join(" ")
        };
        Some((bounded_command(&command), tagged))
    }

    pub(super) fn scan_processes(marker: &str) -> std::io::Result<Vec<RawProcess>> {
        let self_pid = std::process::id();
        let mut processes = Vec::new();
        for pid in list_pids()? {
            if pid == self_pid {
                continue;
            }
            let mut info = MaybeUninit::<ProcBsdInfo>::zeroed();
            // SAFETY: `proc_bsdinfo` is the documented buffer for `PROC_PIDTBSDINFO`.
            let filled = unsafe {
                proc_pidinfo(
                    pid as libc::c_int,
                    PROC_PIDTBSDINFO,
                    0,
                    info.as_mut_ptr().cast::<c_void>(),
                    size_of::<ProcBsdInfo>() as libc::c_int,
                )
            };
            if filled as usize != size_of::<ProcBsdInfo>() {
                continue;
            }
            // SAFETY: the call above filled the whole structure.
            let info = unsafe { info.assume_init() };
            if info.pbi_pid != pid || info.pbi_status == SZOMB {
                continue;
            }
            let (command, tagged) = match read_procargs(pid, marker) {
                Some((command, tagged)) => (command, tagged),
                None => {
                    let comm_end = info
                        .pbi_comm
                        .iter()
                        .position(|byte| *byte == 0)
                        .unwrap_or(info.pbi_comm.len());
                    let comm = String::from_utf8_lossy(&info.pbi_comm[..comm_end]);
                    (bounded_command(&comm), false)
                }
            };
            processes.push(RawProcess {
                pid,
                ppid: info.pbi_ppid,
                pgid: info.pbi_pgid,
                command,
                tagged,
            });
        }
        Ok(processes)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{RawProcess, bounded_command};

    fn read_stat(pid: u32) -> Option<(String, u32, u32)> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let close = stat.rfind(')')?;
        let comm = stat.get(stat.find('(')? + 1..close)?.to_owned();
        let mut fields = stat.get(close + 2..)?.split_whitespace();
        let state = fields.next()?;
        if state == "Z" || state == "X" {
            return None;
        }
        let ppid = fields.next()?.parse().ok()?;
        let pgid = fields.next()?.parse().ok()?;
        Some((comm, ppid, pgid))
    }

    fn read_environ(pid: u32, marker: &[u8]) -> bool {
        let Ok(bytes) = std::fs::read(format!("/proc/{pid}/environ")) else {
            return false;
        };
        bytes.split(|byte| *byte == 0).any(|entry| entry == marker)
    }

    fn read_command(pid: u32, comm: &str) -> String {
        let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            return bounded_command(comm);
        };
        let joined = cmdline
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        if joined.is_empty() {
            bounded_command(comm)
        } else {
            bounded_command(&joined)
        }
    }

    pub(super) fn scan_processes(marker: &str) -> std::io::Result<Vec<RawProcess>> {
        let self_pid = std::process::id();
        let marker = marker.as_bytes();
        let mut processes = Vec::new();
        for entry in std::fs::read_dir("/proc")? {
            let Ok(entry) = entry else {
                continue;
            };
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            if pid <= 1 || pid == self_pid {
                continue;
            }
            let Some((comm, ppid, pgid)) = read_stat(pid) else {
                continue;
            };
            let tagged = read_environ(pid, marker);
            processes.push(RawProcess {
                pid,
                ppid,
                pgid,
                command: read_command(pid, &comm),
                tagged,
            });
        }
        Ok(processes)
    }
}

#[cfg(not(unix))]
fn scan_session_processes(_marker: &str) -> std::io::Result<Vec<SessionProcess>> {
    Ok(Vec::new())
}

#[cfg(not(unix))]
fn signal_pid(_pid: u32, _signal: i32) {}

#[cfg(all(test, unix))]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use super::*;

    fn process_exists(pid: u32) -> bool {
        // SAFETY: `kill(pid, 0)` only probes existence of the target process.
        let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
        result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }

    fn wait_until_gone(pid: u32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if !process_exists(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        !process_exists(pid)
    }

    fn wait_for_pid(path: &Path) -> u32 {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(text) = std::fs::read_to_string(path)
                && let Ok(pid) = text.trim().parse::<u32>()
                && pid > 1
            {
                return pid;
            }
            assert!(
                Instant::now() < deadline,
                "pid file {path:?} was not written"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    struct Reap(Vec<u32>);

    impl Drop for Reap {
        fn drop(&mut self) {
            for &pid in &self.0 {
                signal_pid(pid, libc::SIGKILL);
            }
        }
    }

    fn helper_command(mode: &str, tag: &str, pid_file: &Path) -> Command {
        let mut command = Command::new(std::env::current_exe().expect("current test executable"));
        command
            .args([
                "--exact",
                "runtime::session_processes::tests::process_helper",
                "--nocapture",
            ])
            .env("BRAID_PROCESS_TEST_MODE", mode)
            .env(SESSION_PROCESS_TAG_ENV, tag)
            .env("BRAID_PROCESS_TEST_PID_FILE", pid_file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    fn helper_pid_file(dir: &Path) -> PathBuf {
        dir.join("helper.pid")
    }

    fn child_pid_file(dir: &Path) -> PathBuf {
        dir.join("child.pid")
    }

    #[test]
    fn process_helper() {
        let Ok(mode) = std::env::var("BRAID_PROCESS_TEST_MODE") else {
            return;
        };
        let pid_file =
            PathBuf::from(std::env::var("BRAID_PROCESS_TEST_PID_FILE").expect("pid file env"));
        match mode.as_str() {
            "spawn-background" => {
                // SAFETY: setsid only affects this freshly spawned helper process.
                unsafe {
                    libc::setsid();
                }
                let _ = std::fs::write(&pid_file, std::process::id().to_string());
                let child_file = pid_file.with_file_name("child.pid");
                let script = format!(
                    "/bin/sleep 30 >/dev/null 2>&1 & echo $! > {}",
                    child_file.display()
                );
                let _ = Command::new("/bin/sh").args(["-c", &script]).status();
                std::thread::sleep(Duration::from_secs(30));
            }
            "detached" => {
                // SAFETY: setsid only affects this freshly spawned helper process.
                unsafe {
                    libc::setsid();
                }
                let _ = std::fs::write(&pid_file, std::process::id().to_string());
                std::thread::sleep(Duration::from_secs(30));
            }
            "ignore-term" => {
                // SAFETY: setsid and installing SIG_IGN affect only this dedicated helper.
                unsafe {
                    libc::setsid();
                    libc::signal(libc::SIGTERM, libc::SIG_IGN);
                }
                let _ = std::fs::write(&pid_file, std::process::id().to_string());
                let deadline = Instant::now() + Duration::from_secs(30);
                while Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            _ => {}
        }
    }

    #[test]
    fn scan_finds_tagged_detached_and_reparented_descendants() {
        let dir = tempfile::tempdir().expect("temp dir");
        let tag = format!("test-{}", uuid::Uuid::now_v7());
        let marker = format!("{SESSION_PROCESS_TAG_ENV}={tag}");

        let detached_pid_file = helper_pid_file(dir.path());
        let detached = helper_command("detached", &tag, &detached_pid_file)
            .spawn()
            .expect("spawn detached helper");
        let detached_pid = wait_for_pid(&detached_pid_file);
        let _reap = Reap(vec![detached_pid]);

        let child_dir = tempfile::tempdir().expect("temp dir");
        let helper_pid_path = helper_pid_file(child_dir.path());
        let helper = helper_command("spawn-background", &tag, &helper_pid_path)
            .spawn()
            .expect("spawn background helper");
        let helper_pid = wait_for_pid(&helper_pid_path);
        let child_pid = wait_for_pid(&child_pid_file(child_dir.path()));
        let _reap2 = Reap(vec![helper_pid, child_pid]);

        let found = scan_session_processes(&marker).expect("scan process table");
        assert!(
            found.iter().any(|process| process.pid == detached_pid),
            "setsid-detached tagged process should be attributed: {found:?}"
        );
        assert!(
            found.iter().any(|process| process.pid == child_pid),
            "reparented descendant in the tagged process group should be attributed: {found:?}"
        );
        drop((detached, helper));
    }

    #[tokio::test]
    async fn stop_kills_tagged_tree_and_leaves_other_processes_alive() {
        let dir = tempfile::tempdir().expect("temp dir");
        let tag = format!("test-{}", uuid::Uuid::now_v7());
        let pid_file = helper_pid_file(dir.path());
        let mut helper = helper_command("spawn-background", &tag, &pid_file)
            .spawn()
            .expect("spawn helper");
        let helper_pid = wait_for_pid(&pid_file);
        let child_pid = wait_for_pid(&child_pid_file(dir.path()));
        let mut reap = Reap(vec![helper_pid, child_pid]);

        let mut other = Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .expect("spawn unrelated sleeper");
        let other_pid = other.id();
        reap.0.push(other_pid);

        let stopped = stop_thread_processes(&tag).await.expect("cleanup succeeds");
        assert!(
            stopped.iter().any(|process| process.pid == helper_pid),
            "cleanup should report the helper: {stopped:?}"
        );
        assert!(
            stopped.iter().any(|process| process.pid == child_pid),
            "cleanup should report the reparented child: {stopped:?}"
        );
        let _ = helper.wait();
        assert!(wait_until_gone(helper_pid));
        assert!(wait_until_gone(child_pid));
        assert!(process_exists(other_pid), "untagged process must survive");

        signal_pid(other_pid, libc::SIGKILL);
        let _ = other.wait();
        assert!(wait_until_gone(other_pid));
    }

    #[tokio::test]
    async fn stop_escalates_to_sigkill_for_term_ignoring_process() {
        let dir = tempfile::tempdir().expect("temp dir");
        let tag = format!("test-{}", uuid::Uuid::now_v7());
        let pid_file = helper_pid_file(dir.path());
        let mut helper = helper_command("ignore-term", &tag, &pid_file)
            .spawn()
            .expect("spawn TERM-ignoring helper");
        let pid = wait_for_pid(&pid_file);
        let _reap = Reap(vec![pid]);

        let stopped = stop_thread_processes(&tag).await.expect("cleanup succeeds");
        assert!(stopped.iter().any(|process| process.pid == pid));
        let _ = helper.wait();
        assert!(wait_until_gone(pid));
    }
}
