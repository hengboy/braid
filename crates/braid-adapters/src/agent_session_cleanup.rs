//! Permanent removal of local provider session records for archived Braid threads.
//!
//! Claude Code and Codex keep their transcripts as files beneath the user's home directory, while
//! OpenCode and Antigravity expose a CLI command for deleting a session. The file helpers only
//! delete artifacts that belong to the exact session id and leave every sibling record untouched;
//! session ids are validated as single path segments before any path is built.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use braid_core::ports::{AdapterError, ProviderSessionCleanup};
use braid_core::redaction::redact;

/// Maximum directory depth walked beneath the Codex session roots.
const MAX_CODEX_DEPTH: usize = 4;

/// Upper bound on a provider cleanup command before it is killed.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum UTF-8 byte length of the stderr retained in a command failure.
const MAX_COMMAND_STDERR_BYTES: usize = 4 * 1024;

/// Validates that `session_id` is a single safe path segment before it reaches a path or CLI.
pub fn validate_session_id(session_id: &str) -> Result<(), String> {
    if session_id.trim().is_empty() {
        return Err("session id must not be empty".to_owned());
    }
    if session_id == "." || session_id == ".." {
        return Err("session id must not name a relative directory".to_owned());
    }
    if session_id.starts_with('-') {
        return Err("session id must not start with `-`".to_owned());
    }
    if session_id
        .chars()
        .any(|ch| ch == '/' || ch == '\\' || ch == '\0' || ch.is_control())
    {
        return Err("session id contains a path separator or control character".to_owned());
    }
    Ok(())
}

/// Deletes Claude Code transcript and subagent records for `session_id` beneath `home`.
///
/// Each project directory under `~/.claude/projects` is checked for `<session_id>.jsonl` and the
/// `<session_id>/` directory holding subagent transcripts. The returned count is the number of
/// deleted artifacts (each transcript file and each session directory counts once).
pub fn delete_claude_session_records(
    home: &Path,
    session_id: &str,
) -> Result<ProviderSessionCleanup, String> {
    validate_session_id(session_id)?;
    let projects = home.join(".claude").join("projects");
    let entries = match fs::read_dir(&projects) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(ProviderSessionCleanup::NotFound);
        }
        Err(error) => {
            return Err(format!("failed to read {}: {error}", projects.display()));
        }
    };

    let mut removed: u32 = 0;
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("failed to read {}: {error}", projects.display()))?;
        let file_type = entry
            .file_type()
            .map_err(|error| format!("failed to inspect {}: {error}", entry.path().display()))?;
        if !file_type.is_dir() {
            continue;
        }
        let project = entry.path();
        let transcript = project.join(format!("{session_id}.jsonl"));
        if remove_file_if_present(&transcript)? {
            removed = removed.saturating_add(1);
        }
        let directory = project.join(session_id);
        match fs::symlink_metadata(&directory) {
            Ok(metadata) if metadata.file_type().is_dir() => {
                fs::remove_dir_all(&directory).map_err(|error| {
                    format!("failed to remove {}: {error}", directory.display())
                })?;
                removed = removed.saturating_add(1);
            }
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "failed to inspect {}: {error}",
                    directory.display()
                ));
            }
        }
    }

    Ok(if removed == 0 {
        ProviderSessionCleanup::NotFound
    } else {
        ProviderSessionCleanup::Deleted { removed }
    })
}

/// Deletes Codex session files for `session_id` beneath `home`.
///
/// Both `~/.codex/sessions` (walked up to four directory levels) and `~/.codex/archived_sessions`
/// are searched for `.jsonl` and `.jsonl.zst` files whose stem equals the session id or ends with
/// `-<session_id>`.
pub fn delete_codex_session_records(
    home: &Path,
    session_id: &str,
) -> Result<ProviderSessionCleanup, String> {
    validate_session_id(session_id)?;
    let roots = [
        home.join(".codex").join("sessions"),
        home.join(".codex").join("archived_sessions"),
    ];
    let mut removed: u32 = 0;
    for root in &roots {
        removed = removed.saturating_add(remove_codex_matches(root, session_id)?);
    }
    Ok(if removed == 0 {
        ProviderSessionCleanup::NotFound
    } else {
        ProviderSessionCleanup::Deleted { removed }
    })
}

/// Runs one provider cleanup CLI command with the supplied environment prefix and `HOME=home`.
///
/// The command is killed on timeout or when the future is dropped. A non-zero exit is returned as
/// a protocol error whose bounded stderr is redacted before it is surfaced.
pub async fn run_cleanup_command(
    program: &str,
    args: &[String],
    env: &[(String, String)],
    home: &Path,
) -> Result<(), AdapterError> {
    let mut command = tokio::process::Command::new(program);
    command.args(args).kill_on_drop(true);
    for (key, value) in env {
        command.env(key, value);
    }
    command.env("HOME", home);

    let output = match tokio::time::timeout(COMMAND_TIMEOUT, command.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => {
            return Err(AdapterError::Spawn(format!(
                "failed to run `{program}`: {error}"
            )));
        }
        Err(_) => {
            return Err(AdapterError::Io(format!(
                "`{program}` did not finish within {} seconds",
                COMMAND_TIMEOUT.as_secs()
            )));
        }
    };
    if output.status.success() {
        return Ok(());
    }
    Err(AdapterError::Protocol(format!(
        "`{program}` exited with {}: {}",
        output.status,
        bounded_redacted_stderr(&output.stderr)
    )))
}

fn remove_file_if_present(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() || metadata.file_type().is_symlink() => {
            fs::remove_file(path)
                .map_err(|error| format!("failed to remove {}: {error}", path.display()))?;
            Ok(true)
        }
        Ok(_) => Ok(false),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("failed to inspect {}: {error}", path.display())),
    }
}

fn remove_codex_matches(root: &Path, session_id: &str) -> Result<u32, String> {
    let mut removed: u32 = 0;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((directory, depth)) = stack.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!("failed to read {}: {error}", directory.display()));
            }
        };
        for entry in entries {
            let entry = entry
                .map_err(|error| format!("failed to read {}: {error}", directory.display()))?;
            let file_type = entry.file_type().map_err(|error| {
                format!("failed to inspect {}: {error}", entry.path().display())
            })?;
            if file_type.is_dir() {
                if depth < MAX_CODEX_DEPTH {
                    stack.push((entry.path(), depth + 1));
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !matches_codex_file_name(name, session_id) {
                continue;
            }
            let path = entry.path();
            fs::remove_file(&path)
                .map_err(|error| format!("failed to remove {}: {error}", path.display()))?;
            removed = removed.saturating_add(1);
        }
    }
    Ok(removed)
}

fn matches_codex_file_name(name: &str, session_id: &str) -> bool {
    let is_jsonl = name.ends_with(".jsonl") || name.ends_with(".jsonl.zst");
    if !is_jsonl {
        return false;
    }
    if name == session_id {
        return true;
    }
    let stem = name
        .strip_suffix(".jsonl.zst")
        .or_else(|| name.strip_suffix(".jsonl"))
        .unwrap_or(name);
    stem == session_id || stem.ends_with(&format!("-{session_id}"))
}

fn bounded_redacted_stderr(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let redacted = redact(&text);
    if redacted.len() <= MAX_COMMAND_STDERR_BYTES {
        return redacted.trim_end().to_owned();
    }
    let mut end = MAX_COMMAND_STDERR_BYTES;
    while !redacted.is_char_boundary(end) {
        end -= 1;
    }
    redacted[..end].trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write_file(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(path, contents).expect("write fixture file");
    }

    #[test]
    fn claude_deletes_transcript_and_subagents_and_keeps_unrelated_files() {
        let home = tempdir().expect("temp home");
        let projects = home.path().join(".claude").join("projects");
        let project_a = projects.join("project-a");
        let project_b = projects.join("project-b");
        let session_id = "11111111-2222-3333-4444-555555555555";

        write_file(&project_a.join(format!("{session_id}.jsonl")), "{}\n");
        write_file(
            &project_a
                .join(session_id)
                .join("subagents")
                .join("agent-1.jsonl"),
            "{}\n",
        );
        write_file(&project_a.join("other.jsonl"), "{}\n");
        write_file(&project_b.join(format!("{session_id}.jsonl")), "{}\n");

        let outcome = delete_claude_session_records(home.path(), session_id).expect("cleanup");
        assert_eq!(outcome, ProviderSessionCleanup::Deleted { removed: 3 });
        assert!(!project_a.join(format!("{session_id}.jsonl")).exists());
        assert!(!project_a.join(session_id).exists());
        assert!(!project_b.join(format!("{session_id}.jsonl")).exists());
        assert!(project_a.join("other.jsonl").exists());

        let again = delete_claude_session_records(home.path(), session_id).expect("second cleanup");
        assert_eq!(again, ProviderSessionCleanup::NotFound);
    }

    #[test]
    fn claude_returns_not_found_when_projects_root_is_missing() {
        let home = tempdir().expect("temp home");
        let outcome =
            delete_claude_session_records(home.path(), "missing-session").expect("cleanup");
        assert_eq!(outcome, ProviderSessionCleanup::NotFound);
    }

    #[test]
    fn codex_deletes_matching_files_in_sessions_and_archived_sessions() {
        let home = tempdir().expect("temp home");
        let codex = home.path().join(".codex");
        let sessions = codex.join("sessions");
        let archived = codex.join("archived_sessions");
        let session_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

        let nested = sessions.join("2026").join("12").join("22");
        let matching_nested =
            nested.join(format!("rollout-2026-12-22T10-00-00-{session_id}.jsonl"));
        let matching_bare = sessions.join(format!("{session_id}.jsonl"));
        let matching_archived = archived.join(format!(
            "rollout-2026-12-22T11-00-00-{session_id}.jsonl.zst"
        ));
        let unrelated = nested.join("rollout-2026-12-22T09-00-00-other.jsonl");
        let prefix_only = nested.join(format!("x{session_id}.jsonl"));
        let too_deep = sessions
            .join("a")
            .join("b")
            .join("c")
            .join("d")
            .join("e")
            .join(format!("rollout-{session_id}.jsonl"));

        write_file(&matching_nested, "session\n");
        write_file(&matching_bare, "session\n");
        write_file(&matching_archived, "session\n");
        write_file(&unrelated, "other\n");
        write_file(&prefix_only, "other\n");
        write_file(&too_deep, "deep\n");

        let outcome = delete_codex_session_records(home.path(), session_id).expect("cleanup");
        assert_eq!(outcome, ProviderSessionCleanup::Deleted { removed: 3 });
        assert!(!matching_nested.exists());
        assert!(!matching_bare.exists());
        assert!(!matching_archived.exists());
        assert!(unrelated.exists());
        assert!(prefix_only.exists());
        assert!(too_deep.exists());

        let again = delete_codex_session_records(home.path(), session_id).expect("second cleanup");
        assert_eq!(again, ProviderSessionCleanup::NotFound);
    }

    #[test]
    fn invalid_session_ids_are_rejected_without_deleting_anything() {
        let home = tempdir().expect("temp home");
        let projects = home.path().join(".claude").join("projects").join("project");
        let sentinel = projects.join("keep.jsonl");
        write_file(&sentinel, "{}\n");

        for invalid in [
            "",
            "   ",
            ".",
            "..",
            "-n",
            "--help",
            "a/b",
            "a\\b",
            "a\0b",
            "../escape",
        ] {
            let claude = delete_claude_session_records(home.path(), invalid);
            assert!(
                claude.is_err(),
                "claude should reject {invalid:?}: {claude:?}"
            );
            let codex = delete_codex_session_records(home.path(), invalid);
            assert!(codex.is_err(), "codex should reject {invalid:?}: {codex:?}");
        }
        assert!(sentinel.exists());
    }

    #[cfg(unix)]
    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let path = dir.join(name);
        fs::write(&path, body).expect("write script");
        let mut permissions = fs::metadata(&path).expect("script metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).expect("chmod script");
        path
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn command_helper_passes_args_env_and_home() {
        let home = tempdir().expect("temp home");
        let dir = tempdir().expect("script dir");
        let log = dir.path().join("invocation.log");
        let script = write_script(
            dir.path(),
            "fake-installed-cli.sh",
            "#!/bin/sh\n\
             printf 'args=%s\\n' \"$*\" > \"$CLEANUP_TEST_LOG\"\n\
             printf 'prefix=%s\\n' \"$CLEANUP_TEST_PREFIX\" >> \"$CLEANUP_TEST_LOG\"\n\
             printf 'home=%s\\n' \"$HOME\" >> \"$CLEANUP_TEST_LOG\"\n",
        );
        let program = script.to_string_lossy().into_owned();
        let args = vec![
            "session".to_owned(),
            "delete".to_owned(),
            "session-123".to_owned(),
        ];
        let env = vec![
            (
                "CLEANUP_TEST_LOG".to_owned(),
                log.to_string_lossy().into_owned(),
            ),
            ("CLEANUP_TEST_PREFIX".to_owned(), "present".to_owned()),
        ];

        run_cleanup_command(&program, &args, &env, home.path())
            .await
            .expect("command succeeds");

        let logged = fs::read_to_string(&log).expect("read invocation log");
        assert!(
            logged.contains("args=session delete session-123"),
            "{logged}"
        );
        assert!(logged.contains("prefix=present"), "{logged}");
        assert!(
            logged.contains(&format!("home={}", home.path().display())),
            "{logged}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn command_helper_returns_redacted_bounded_error_on_failure() {
        let home = tempdir().expect("temp home");
        let dir = tempdir().expect("script dir");
        let token = "0123456789abcdef".repeat(4);
        let script = write_script(
            dir.path(),
            "fake-failing-cli.sh",
            &format!(
                "#!/bin/sh\n\
                 printf 'auth failed: Bearer {token}\\n' >&2\n\
                 exit 7\n"
            ),
        );
        let program = script.to_string_lossy().into_owned();

        let error = run_cleanup_command(&program, &[], &[], home.path())
            .await
            .expect_err("nonzero exit should fail");
        let message = error.to_string();
        assert!(message.contains("auth failed"), "{message}");
        assert!(!message.contains(&token), "{message}");
        assert!(message.contains("[redacted]"), "{message}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn command_helper_truncates_long_stderr() {
        let home = tempdir().expect("temp home");
        let dir = tempdir().expect("script dir");
        let script = write_script(
            dir.path(),
            "fake-noisy-cli.sh",
            "#!/bin/sh\n\
             i=0\n\
             while [ $i -lt 10000 ]; do printf 'x'; i=$((i + 1)); done >&2\n\
             exit 1\n",
        );
        let program = script.to_string_lossy().into_owned();

        let error = run_cleanup_command(&program, &[], &[], home.path())
            .await
            .expect_err("nonzero exit should fail");
        let message = error.to_string();
        assert!(
            message.matches('x').count() <= MAX_COMMAND_STDERR_BYTES,
            "{message}"
        );
        assert!(
            error.to_string().len() < MAX_COMMAND_STDERR_BYTES + 512,
            "{}",
            error.to_string().len()
        );
    }
}
