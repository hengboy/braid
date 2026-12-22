//! Bounded discovery and parsing of local Claude Code and Codex session histories.
//!
//! Scanning reads only a small metadata head of each session file to group project directories,
//! while importing reads bounded session files and produces Braid-owned history sessions. Every
//! limit is explicit: files scanned per source, imported sessions per project, turns per session
//! and bytes read per file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use braid_core::storage::agent_history::{AgentHistorySession, AgentHistoryTool, AgentHistoryTurn};
use serde_json::Value;

/// Source identifier for Claude Code history.
pub const SOURCE_CLAUDE: &str = "claude";
/// Source identifier for Codex history.
pub const SOURCE_CODEX: &str = "codex";
/// Maximum number of recent preview messages returned for a session.
pub const PREVIEW_MESSAGE_LIMIT: usize = 5;

const METADATA_READ_BYTES: u64 = 128 * 1024;
const METADATA_LINES: usize = 64;
const IMPORT_READ_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SCANNED_FILES_PER_SOURCE: usize = 500;
const MAX_IMPORTED_SESSIONS_PER_PROJECT: usize = 100;
const MAX_TURNS_PER_SESSION: usize = 200;
const MAX_TITLE_CHARS: usize = 80;
const MAX_TOOL_TEXT_CHARS: usize = 500;
const MAX_PREVIEW_MESSAGE_CHARS: usize = 2000;
const MAX_FIRST_PROMPT_CHARS: usize = 4000;
const MAX_CODEX_DEPTH: usize = 4;
const CROSS_FAMILY_DEDUP_WINDOW_MS: i64 = 5_000;
const FALLBACK_MODEL: &str = "imported";

/// One project directory discovered across the supported local agent histories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSessionProject {
    /// Canonical absolute project directory.
    pub path: String,
    /// Basename of the project directory.
    pub title: String,
    /// Sorted source identifiers that reported sessions for this project.
    pub sources: Vec<String>,
    /// Number of session files discovered for this project.
    pub thread_count: u32,
    /// Most recent session activity in epoch milliseconds.
    pub last_active_at: Option<i64>,
    /// Best-effort normalized Git origin, such as `github.com/owner/repo`.
    pub repo: Option<String>,
}

/// Result of scanning local agent histories for importable projects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentSessionScan {
    /// Grouped project candidates.
    pub candidates: Vec<AgentSessionProject>,
    /// Whether a scan cap truncated the discovered file set.
    pub truncated: bool,
}

/// Result of reading the full sessions of one selected project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentSessionRead {
    /// Parsed sessions ready for storage import.
    pub sessions: Vec<AgentHistorySession>,
    /// Session files skipped because they were too large or beyond the import cap.
    pub skipped_sessions: u32,
    /// Turns dropped after a session exceeded the per-session turn cap.
    pub skipped_turns: u32,
    /// Whether an import cap was hit while reading.
    pub truncated: bool,
}

/// One text-only preview message of a discovered session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSessionPreviewMessage {
    /// Message role, `user` or `assistant`.
    pub role: String,
    /// Trimmed message text.
    pub text: String,
}

/// One local agent session discovered across the supported histories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSessionCandidate {
    /// Stable identity in the form `{source}:{session_id}`.
    pub key: String,
    /// Originating agent provider identifier.
    pub source: String,
    /// Identifier the originating provider assigned to the session.
    pub session_id: String,
    /// Display title derived from a custom title or the first user message.
    pub title: String,
    /// Canonical absolute project directory.
    pub cwd: String,
    /// Git branch reported by the transcript or project checkout.
    pub branch: Option<String>,
    /// Last assistant model reported by the session.
    pub model: Option<String>,
    /// Number of conversation turns produced by the parser.
    pub message_count: u32,
    /// Number of subagent transcripts associated with the session.
    pub subagent_count: u32,
    /// Most recent activity timestamp in epoch milliseconds.
    pub updated_at: Option<i64>,
    /// Absolute path of the session transcript file.
    pub file_path: String,
    /// Command that resumes the session in the originating agent.
    pub resume_command: String,
    /// Last few text-only preview messages.
    pub preview_messages: Vec<AgentSessionPreviewMessage>,
    /// First user message text, when present.
    pub first_prompt: Option<String>,
    /// Whether the session has at least one turn and can be resumed.
    pub resumable: bool,
}

/// Result of scanning local agent histories for individual sessions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentSessionHistoryScan {
    /// Discovered session candidates.
    pub sessions: Vec<AgentSessionCandidate>,
    /// Whether a scan cap truncated the discovered file set.
    pub truncated: bool,
}

/// Result of reading one discovered session's full transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSessionHistoryRead {
    /// Parsed session ready for storage import.
    pub session: AgentHistorySession,
    /// Git branch recorded by the transcript or project checkout.
    pub branch: Option<String>,
    /// First user message text, when present.
    pub first_prompt: Option<String>,
    /// Last few text-only preview messages.
    pub preview_messages: Vec<AgentSessionPreviewMessage>,
    /// Number of subagent transcripts associated with the session.
    pub subagent_count: u32,
    /// Absolute path of the session transcript file.
    pub file_path: String,
    /// Command that resumes the session in the originating agent.
    pub resume_command: String,
}

#[derive(Debug, Clone)]
struct SessionFileMeta {
    source: &'static str,
    path: PathBuf,
    cwd: String,
    session_id: String,
    timestamp_ms: Option<i64>,
    mtime_ms: Option<i64>,
}

#[derive(Debug, Default)]
struct Discovery {
    files: Vec<PathBuf>,
    truncated: bool,
}

#[derive(Debug, Default)]
struct CandidateBuilder {
    path: String,
    title: String,
    sources: BTreeSet<String>,
    thread_count: u32,
    last_active_at: Option<i64>,
    repo: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone)]
struct RawMessage {
    role: Role,
    text: String,
    timestamp_ms: Option<i64>,
    model: Option<String>,
    tool_calls: Vec<ToolCallEvent>,
    tool_results: Vec<ToolResultEvent>,
}

#[derive(Debug, Clone)]
struct ToolCallEvent {
    id: Option<String>,
    name: String,
    input: Option<String>,
}

#[derive(Debug, Clone)]
struct ToolResultEvent {
    id: Option<String>,
    output: String,
    timestamp_ms: Option<i64>,
}

#[derive(Debug, Default)]
struct ParsedTranscript {
    turns: Vec<AgentHistoryTurn>,
    model: Option<String>,
    preview_messages: Vec<AgentSessionPreviewMessage>,
    first_prompt: Option<String>,
    branch: Option<String>,
    title_hint: Option<String>,
    cwd: Option<String>,
    last_timestamp_ms: Option<i64>,
}

#[derive(Debug)]
struct PendingTurn {
    user_text: String,
    created_at: i64,
    assistant_parts: Vec<String>,
    finished_at: Option<i64>,
    tools: Vec<AgentHistoryTool>,
    tool_ids: Vec<Option<String>>,
}

/// Scan both local agent history trees rooted at the default locations for `home`.
pub fn scan_agent_sessions(home: &Path) -> AgentSessionScan {
    let (claude_projects, codex_sessions) = default_roots(home);
    scan_agent_sessions_with_roots(&claude_projects, &codex_sessions)
}

/// Scan explicit Claude `projects` and Codex `sessions` roots.
pub fn scan_agent_sessions_with_roots(
    claude_projects: &Path,
    codex_sessions: &Path,
) -> AgentSessionScan {
    let mut truncated = false;
    let mut files_meta: Vec<SessionFileMeta> = Vec::new();

    let claude = discover_claude_files(claude_projects, MAX_SCANNED_FILES_PER_SOURCE);
    truncated |= claude.truncated;
    for path in claude.files {
        if let Some(meta) = claude_metadata(&path) {
            files_meta.push(meta);
        }
    }

    let codex = discover_codex_files(codex_sessions, MAX_SCANNED_FILES_PER_SOURCE);
    truncated |= codex.truncated;
    for path in codex.files {
        if let Some(meta) = codex_metadata(&path) {
            files_meta.push(meta);
        }
    }

    let mut grouped: BTreeMap<String, CandidateBuilder> = BTreeMap::new();
    for meta in files_meta {
        let builder = grouped
            .entry(meta.cwd.clone())
            .or_insert_with(|| CandidateBuilder {
                path: meta.cwd.clone(),
                title: project_title(&meta.cwd),
                repo: git_origin_repo(Path::new(&meta.cwd)),
                ..CandidateBuilder::default()
            });
        builder.sources.insert(meta.source.to_owned());
        builder.thread_count = builder.thread_count.saturating_add(1);
        let active_at = meta.mtime_ms.or(meta.timestamp_ms);
        builder.last_active_at = match (builder.last_active_at, active_at) {
            (Some(left), Some(right)) => Some(left.max(right)),
            (Some(left), None) => Some(left),
            (None, Some(right)) => Some(right),
            (None, None) => None,
        };
    }

    let mut candidates: Vec<AgentSessionProject> = grouped
        .into_values()
        .map(|builder| AgentSessionProject {
            path: builder.path,
            title: builder.title,
            sources: builder.sources.into_iter().collect(),
            thread_count: builder.thread_count,
            last_active_at: builder.last_active_at,
            repo: builder.repo,
        })
        .collect();
    candidates.sort_by(|left, right| {
        right
            .last_active_at
            .cmp(&left.last_active_at)
            .then_with(|| left.path.cmp(&right.path))
    });

    AgentSessionScan {
        candidates,
        truncated,
    }
}

/// Read the bounded sessions of one discovered project path from the requested sources.
pub fn read_agent_sessions(home: &Path, path: &Path, sources: &[String]) -> AgentSessionRead {
    let (claude_projects, codex_sessions) = default_roots(home);
    read_agent_sessions_with_roots(&claude_projects, &codex_sessions, path, sources)
}

/// Read the bounded sessions of one project from explicit Claude and Codex roots.
pub fn read_agent_sessions_with_roots(
    claude_projects: &Path,
    codex_sessions: &Path,
    path: &Path,
    sources: &[String],
) -> AgentSessionRead {
    let target = fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_string();
    let include_claude = sources.is_empty() || sources.iter().any(|source| source == SOURCE_CLAUDE);
    let include_codex = sources.is_empty() || sources.iter().any(|source| source == SOURCE_CODEX);

    let mut read = AgentSessionRead::default();
    let mut matched: Vec<SessionFileMeta> = Vec::new();

    if include_claude {
        let discovery = discover_claude_files(claude_projects, MAX_SCANNED_FILES_PER_SOURCE);
        read.truncated |= discovery.truncated;
        for file in discovery.files {
            if let Some(meta) = claude_metadata(&file)
                && meta.cwd == target
            {
                matched.push(meta);
            }
        }
    }
    if include_codex {
        let discovery = discover_codex_files(codex_sessions, MAX_SCANNED_FILES_PER_SOURCE);
        read.truncated |= discovery.truncated;
        for file in discovery.files {
            if let Some(meta) = codex_metadata(&file)
                && meta.cwd == target
            {
                matched.push(meta);
            }
        }
    }

    matched.sort_by(|left, right| {
        let left_time = left.mtime_ms.or(left.timestamp_ms).unwrap_or(0);
        let right_time = right.mtime_ms.or(right.timestamp_ms).unwrap_or(0);
        right_time
            .cmp(&left_time)
            .then_with(|| left.path.cmp(&right.path))
    });
    if matched.len() > MAX_IMPORTED_SESSIONS_PER_PROJECT {
        read.skipped_sessions = read
            .skipped_sessions
            .saturating_add((matched.len() - MAX_IMPORTED_SESSIONS_PER_PROJECT) as u32);
        read.truncated = true;
        matched.truncate(MAX_IMPORTED_SESSIONS_PER_PROJECT);
    }

    for meta in matched {
        let Ok(file_length) = fs::metadata(&meta.path).map(|data| data.len()) else {
            read.skipped_sessions = read.skipped_sessions.saturating_add(1);
            continue;
        };
        if file_length > IMPORT_READ_BYTES {
            read.skipped_sessions = read.skipped_sessions.saturating_add(1);
            read.truncated = true;
            continue;
        }
        let Ok(file) = File::open(&meta.path) else {
            read.skipped_sessions = read.skipped_sessions.saturating_add(1);
            continue;
        };
        let mut bytes = Vec::new();
        let mut limited = file.take(IMPORT_READ_BYTES.saturating_add(1));
        if limited.read_to_end(&mut bytes).is_err() {
            read.skipped_sessions = read.skipped_sessions.saturating_add(1);
            continue;
        }
        if bytes.len() as u64 > IMPORT_READ_BYTES {
            read.skipped_sessions = read.skipped_sessions.saturating_add(1);
            read.truncated = true;
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let fallback_ms = meta.mtime_ms.or(meta.timestamp_ms).unwrap_or_default();
        let (mut turns, model) = match meta.source {
            SOURCE_CLAUDE => parse_claude_file(&text, fallback_ms),
            SOURCE_CODEX => parse_codex_file(&text, fallback_ms),
            _ => (Vec::new(), None),
        };
        if turns.len() > MAX_TURNS_PER_SESSION {
            read.skipped_turns = read
                .skipped_turns
                .saturating_add((turns.len() - MAX_TURNS_PER_SESSION) as u32);
            read.truncated = true;
            turns.truncate(MAX_TURNS_PER_SESSION);
        }
        let updated_at = meta
            .mtime_ms
            .or(meta.timestamp_ms)
            .or_else(|| {
                turns
                    .last()
                    .map(|turn| turn.finished_at.unwrap_or(turn.created_at))
            })
            .unwrap_or_default();
        let title = session_title(
            turns.first().map(|turn| turn.user_text.as_str()),
            meta.source,
        );
        let session_id = if meta.session_id.trim().is_empty() {
            file_stem(&meta.path)
        } else {
            meta.session_id.clone()
        };
        read.sessions.push(AgentHistorySession {
            source: meta.source.to_owned(),
            session_id,
            title,
            updated_at,
            model: Some(model.unwrap_or_else(|| FALLBACK_MODEL.to_owned())),
            turns,
        });
    }

    read
}

/// Scan both local agent history trees rooted at the default locations for `home`.
pub fn scan_agent_history_sessions(home: &Path) -> AgentSessionHistoryScan {
    let (claude_projects, codex_sessions) = default_roots(home);
    scan_agent_history_sessions_with_roots(&claude_projects, &codex_sessions)
}

/// Scan explicit Claude `projects` and Codex `sessions` roots for individual sessions.
pub fn scan_agent_history_sessions_with_roots(
    claude_projects: &Path,
    codex_sessions: &Path,
) -> AgentSessionHistoryScan {
    let mut truncated = false;
    let mut sessions = Vec::new();

    let claude = discover_claude_files(claude_projects, MAX_SCANNED_FILES_PER_SOURCE);
    truncated |= claude.truncated;
    for path in claude.files {
        if let Some(meta) = claude_metadata(&path)
            && let Some(candidate) = build_session_candidate(&meta)
        {
            sessions.push(candidate);
        }
    }

    let codex = discover_codex_files(codex_sessions, MAX_SCANNED_FILES_PER_SOURCE);
    truncated |= codex.truncated;
    for path in codex.files {
        if let Some(meta) = codex_metadata(&path)
            && let Some(candidate) = build_session_candidate(&meta)
        {
            sessions.push(candidate);
        }
    }

    sessions.sort_by(|left, right| {
        right
            .updated_at
            .unwrap_or(i64::MIN)
            .cmp(&left.updated_at.unwrap_or(i64::MIN))
            .then_with(|| left.key.cmp(&right.key))
    });

    AgentSessionHistoryScan {
        sessions,
        truncated,
    }
}

/// Read one discovered session's full transcript from the default history roots for `home`.
pub fn read_agent_history_session(
    home: &Path,
    source: &str,
    session_id: &str,
) -> Result<AgentSessionHistoryRead, String> {
    let (claude_projects, codex_sessions) = default_roots(home);
    read_agent_history_session_with_roots(&claude_projects, &codex_sessions, source, session_id)
}

/// Read one session transcript directly from an explicit transcript file path.
pub fn read_agent_history_session_from_path(
    path: &Path,
    source: &str,
    session_id: &str,
) -> Result<AgentSessionHistoryRead, String> {
    if source != SOURCE_CLAUDE && source != SOURCE_CODEX {
        return Err(format!("transcriptNotFound: unsupported source {source}"));
    }
    let meta = match source {
        SOURCE_CLAUDE => claude_metadata(path),
        SOURCE_CODEX => codex_metadata(path),
        _ => None,
    };
    let resolved_id = if session_id.trim().is_empty() {
        meta.as_ref()
            .map(normalized_session_id)
            .unwrap_or_else(|| file_stem(path))
    } else {
        session_id.to_owned()
    };
    read_session_from_path(path, source, &resolved_id, meta.as_ref())
}

fn read_agent_history_session_with_roots(
    claude_projects: &Path,
    codex_sessions: &Path,
    source: &str,
    session_id: &str,
) -> Result<AgentSessionHistoryRead, String> {
    let discovery = match source {
        SOURCE_CLAUDE => discover_claude_files(claude_projects, MAX_SCANNED_FILES_PER_SOURCE),
        SOURCE_CODEX => discover_codex_files(codex_sessions, MAX_SCANNED_FILES_PER_SOURCE),
        _ => return Err(format!("transcriptNotFound: unsupported source {source}")),
    };
    let mut stem_fallback: Option<PathBuf> = None;
    for path in discovery.files {
        if stem_fallback.is_none() && file_stem(&path) == session_id {
            stem_fallback = Some(path.clone());
        }
        let meta = match source {
            SOURCE_CLAUDE => claude_metadata(&path),
            SOURCE_CODEX => codex_metadata(&path),
            _ => None,
        };
        if let Some(meta) = meta
            && normalized_session_id(&meta) == session_id
        {
            return read_session_from_path(&meta.path, source, session_id, Some(&meta));
        }
    }
    if let Some(path) = stem_fallback {
        return read_session_from_path(&path, source, session_id, None);
    }
    Err(format!(
        "transcriptNotFound: no {source} transcript found for session {session_id}"
    ))
}

fn build_session_candidate(meta: &SessionFileMeta) -> Option<AgentSessionCandidate> {
    let text = read_bounded_transcript(&meta.path).ok()?;
    let fallback_ms = meta.mtime_ms.or(meta.timestamp_ms).unwrap_or_default();
    let mut parsed = parse_transcript(meta.source, &text, fallback_ms);
    if parsed.turns.len() > MAX_TURNS_PER_SESSION {
        parsed.turns.truncate(MAX_TURNS_PER_SESSION);
    }
    let session_id = normalized_session_id(meta);
    let updated_at = max_timestamp([meta.mtime_ms, meta.timestamp_ms, parsed.last_timestamp_ms]);
    let branch = parsed
        .branch
        .clone()
        .or_else(|| git_branch(Path::new(&meta.cwd)));
    let message_count = parsed.turns.len().min(u32::MAX as usize) as u32;
    let file_path = absolute_path_string(&meta.path);
    Some(AgentSessionCandidate {
        key: format!("{}:{}", meta.source, session_id),
        source: meta.source.to_owned(),
        session_id: session_id.clone(),
        title: candidate_title(
            parsed.title_hint.as_deref(),
            parsed.first_prompt.as_deref(),
            meta.source,
        ),
        cwd: meta.cwd.clone(),
        branch,
        model: parsed.model,
        message_count,
        subagent_count: subagent_count(meta.source, &meta.path, &session_id),
        updated_at,
        file_path,
        resume_command: resume_command(meta.source, &session_id),
        preview_messages: parsed.preview_messages,
        first_prompt: parsed.first_prompt,
        resumable: message_count > 0,
    })
}

fn read_session_from_path(
    path: &Path,
    source: &str,
    session_id: &str,
    meta: Option<&SessionFileMeta>,
) -> Result<AgentSessionHistoryRead, String> {
    let text = read_bounded_transcript(path)?;
    let fallback_ms = meta
        .and_then(|meta| meta.mtime_ms.or(meta.timestamp_ms))
        .or_else(|| file_mtime_ms(path))
        .unwrap_or_default();
    let mut parsed = parse_transcript(source, &text, fallback_ms);
    if parsed.turns.len() > MAX_TURNS_PER_SESSION {
        parsed.turns.truncate(MAX_TURNS_PER_SESSION);
    }
    if parsed.turns.is_empty() {
        return Err(format!(
            "transcriptEmpty: {source} session {session_id} has no messages"
        ));
    }
    let mtime = meta
        .and_then(|meta| meta.mtime_ms)
        .or_else(|| file_mtime_ms(path));
    let timestamp = meta.and_then(|meta| meta.timestamp_ms);
    let updated_at = max_timestamp([mtime, timestamp, parsed.last_timestamp_ms])
        .filter(|value| *value > 0)
        .unwrap_or_else(now_ms_nonzero);
    let cwd = meta
        .map(|meta| meta.cwd.clone())
        .or_else(|| parsed.cwd.clone());
    let branch = parsed
        .branch
        .clone()
        .or_else(|| cwd.as_deref().and_then(|cwd| git_branch(Path::new(cwd))));
    let title = candidate_title(
        parsed.title_hint.as_deref(),
        parsed.first_prompt.as_deref(),
        source,
    );
    let first_prompt = parsed.first_prompt;
    let preview_messages = parsed.preview_messages;
    let subagent_count = subagent_count(source, path, session_id);
    let file_path = absolute_path_string(path);
    let session = AgentHistorySession {
        source: source.to_owned(),
        session_id: session_id.to_owned(),
        title,
        updated_at,
        model: parsed.model,
        turns: parsed.turns,
    };
    Ok(AgentSessionHistoryRead {
        session,
        branch,
        first_prompt,
        preview_messages,
        subagent_count,
        file_path,
        resume_command: resume_command(source, session_id),
    })
}

fn normalized_session_id(meta: &SessionFileMeta) -> String {
    if meta.session_id.trim().is_empty() {
        file_stem(&meta.path)
    } else {
        meta.session_id.clone()
    }
}

fn candidate_title(custom: Option<&str>, first_prompt: Option<&str>, source: &str) -> String {
    let collapse = |text: &str| {
        let single_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if single_line.is_empty() {
            None
        } else {
            Some(
                first_chars(&single_line, MAX_TITLE_CHARS)
                    .trim_end()
                    .to_owned(),
            )
        }
    };
    if let Some(title) = custom.and_then(collapse) {
        return title;
    }
    first_prompt
        .and_then(collapse)
        .unwrap_or_else(|| format!("{source} session"))
}

fn resume_command(source: &str, session_id: &str) -> String {
    match source {
        SOURCE_CLAUDE => format!("claude --resume {session_id}"),
        SOURCE_CODEX => format!("codex resume {session_id}"),
        _ => String::new(),
    }
}

fn subagent_count(source: &str, path: &Path, session_id: &str) -> u32 {
    if source != SOURCE_CLAUDE {
        return 0;
    }
    if !is_safe_path_segment(session_id) {
        return 0;
    }
    let Some(parent) = path.parent() else {
        return 0;
    };
    let directory = parent.join(session_id).join("subagents");
    let Ok(entries) = fs::read_dir(directory) else {
        return 0;
    };
    let count = entries
        .flatten()
        .filter(|entry| {
            entry
                .file_type()
                .map(|kind| kind.is_file())
                .unwrap_or(false)
                && is_jsonl(&entry.path())
        })
        .count();
    count.min(u32::MAX as usize) as u32
}

fn is_safe_path_segment(segment: &str) -> bool {
    !segment.trim().is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains('/')
        && !segment.contains('\\')
        && !segment.contains('\0')
}

fn max_timestamp<const N: usize>(values: [Option<i64>; N]) -> Option<i64> {
    values.into_iter().flatten().max()
}

fn now_ms_nonzero() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_millis() as i64)
        .filter(|value| *value > 0)
        .unwrap_or(1)
}

/// Resolve the default history roots beneath the caller-supplied home directory.
///
/// The injected home stays authoritative so tests and sandboxes never read ambient user history.
fn default_roots(home: &Path) -> (PathBuf, PathBuf) {
    (
        home.join(".claude").join("projects"),
        home.join(".codex").join("sessions"),
    )
}

fn discover_claude_files(root: &Path, limit: usize) -> Discovery {
    let mut files = Vec::new();
    let Ok(projects) = fs::read_dir(root) else {
        return Discovery::default();
    };
    for project in projects.flatten() {
        let Ok(file_type) = project.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(project.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_file() && is_jsonl(&entry.path()) {
                files.push(entry.path());
            }
        }
    }
    let truncated = sort_and_truncate_recent(&mut files, limit);
    Discovery { files, truncated }
}

fn discover_codex_files(root: &Path, limit: usize) -> Discovery {
    let mut files = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                if depth < MAX_CODEX_DEPTH {
                    stack.push((entry.path(), depth + 1));
                }
            } else if file_type.is_file() && is_jsonl(&entry.path()) {
                files.push(entry.path());
            }
        }
    }
    let truncated = sort_and_truncate_recent(&mut files, limit);
    Discovery { files, truncated }
}

/// Keep the newest session files first, breaking equal mtimes by path, then apply the cap.
fn sort_and_truncate_recent(files: &mut Vec<PathBuf>, limit: usize) -> bool {
    files.sort_by(|left, right| {
        let left_mtime = file_mtime_ms(left).unwrap_or(i64::MIN);
        let right_mtime = file_mtime_ms(right).unwrap_or(i64::MIN);
        right_mtime.cmp(&left_mtime).then_with(|| left.cmp(right))
    });
    let truncated = files.len() > limit;
    if truncated {
        files.truncate(limit);
    }
    truncated
}

fn is_jsonl(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("jsonl"))
}

fn claude_metadata(path: &Path) -> Option<SessionFileMeta> {
    let mtime_ms = file_mtime_ms(path);
    let mut cwd: Option<String> = None;
    let mut session_id: Option<String> = None;
    let mut timestamp_ms: Option<i64> = None;

    for line in read_head_lines(path, METADATA_READ_BYTES, METADATA_LINES) {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let record_type = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if record_type != "user" && record_type != "assistant" {
            continue;
        }
        if cwd.is_none() {
            cwd = value
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned);
        }
        if session_id.is_none() {
            session_id = value
                .get("sessionId")
                .and_then(Value::as_str)
                .or_else(|| value.get("session_id").and_then(Value::as_str))
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned);
        }
        if timestamp_ms.is_none() {
            timestamp_ms = value
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(parse_iso8601_ms);
        }
        if cwd.is_some() && session_id.is_some() && timestamp_ms.is_some() {
            break;
        }
    }

    let cwd = valid_existing_dir(cwd.as_deref()?)?;
    Some(SessionFileMeta {
        source: SOURCE_CLAUDE,
        path: path.to_path_buf(),
        cwd,
        session_id: session_id.unwrap_or_else(|| file_stem(path)),
        timestamp_ms,
        mtime_ms,
    })
}

fn codex_metadata(path: &Path) -> Option<SessionFileMeta> {
    let mtime_ms = file_mtime_ms(path);
    for line in read_head_lines(path, METADATA_READ_BYTES, METADATA_LINES) {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) != Some("session_meta") {
            continue;
        }
        let payload = value.get("payload").filter(|payload| payload.is_object());
        let cwd = payload
            .and_then(|payload| payload.get("cwd"))
            .and_then(Value::as_str)
            .or_else(|| value.get("cwd").and_then(Value::as_str));
        let id = payload
            .and_then(|payload| payload.get("id"))
            .and_then(Value::as_str)
            .or_else(|| {
                payload
                    .and_then(|payload| payload.get("session_id"))
                    .and_then(Value::as_str)
            })
            .or_else(|| value.get("id").and_then(Value::as_str));
        let timestamp = payload
            .and_then(|payload| payload.get("timestamp"))
            .and_then(Value::as_str)
            .or_else(|| value.get("timestamp").and_then(Value::as_str));
        let cwd = valid_existing_dir(cwd?)?;
        return Some(SessionFileMeta {
            source: SOURCE_CODEX,
            path: path.to_path_buf(),
            cwd,
            session_id: id
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| file_stem(path)),
            timestamp_ms: timestamp.and_then(parse_iso8601_ms),
            mtime_ms,
        });
    }
    None
}

fn parse_transcript(source: &str, text: &str, fallback_ms: i64) -> ParsedTranscript {
    match source {
        SOURCE_CLAUDE => parse_claude_transcript(text, fallback_ms),
        SOURCE_CODEX => parse_codex_transcript(text, fallback_ms),
        _ => ParsedTranscript::default(),
    }
}

fn parse_claude_file(text: &str, fallback_ms: i64) -> (Vec<AgentHistoryTurn>, Option<String>) {
    let parsed = parse_claude_transcript(text, fallback_ms);
    (parsed.turns, parsed.model)
}

fn parse_codex_file(text: &str, fallback_ms: i64) -> (Vec<AgentHistoryTurn>, Option<String>) {
    let parsed = parse_codex_transcript(text, fallback_ms);
    (parsed.turns, parsed.model)
}

fn parse_claude_transcript(text: &str, fallback_ms: i64) -> ParsedTranscript {
    let mut parsed = ParsedTranscript::default();
    let mut messages = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let timestamp_ms = value
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_iso8601_ms);
        record_timestamp(&mut parsed, timestamp_ms);
        if parsed.title_hint.is_none() {
            parsed.title_hint = claude_title_hint(&value);
        }
        if parsed.cwd.is_none() {
            parsed.cwd = value
                .get("cwd")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|cwd| !cwd.is_empty())
                .map(str::to_owned);
        }
        if let Some(branch) = value
            .get("gitBranch")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|branch| !branch.is_empty())
        {
            parsed.branch = Some(branch.to_owned());
        }
        let record_type = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if record_type != "user" && record_type != "assistant" {
            continue;
        }
        if record_type == "user"
            && value
                .get("isMeta")
                .and_then(Value::as_bool)
                .is_some_and(|is_meta| is_meta)
        {
            continue;
        }
        let message = value.get("message");
        let role_name = message
            .and_then(|message| message.get("role"))
            .and_then(Value::as_str)
            .unwrap_or(record_type);
        let role = match role_name {
            "user" => Role::User,
            "assistant" => Role::Assistant,
            _ => continue,
        };
        let content = message
            .and_then(|message| message.get("content"))
            .or_else(|| value.get("content"));
        let text = extract_content_text(content);
        let tool_calls = if role == Role::Assistant {
            extract_claude_tool_calls(content)
        } else {
            Vec::new()
        };
        let tool_results = if role == Role::User {
            extract_claude_tool_results(content, timestamp_ms)
        } else {
            Vec::new()
        };
        if text.trim().is_empty() && tool_calls.is_empty() && tool_results.is_empty() {
            continue;
        }
        let model = if role == Role::Assistant {
            message
                .and_then(|message| message.get("model"))
                .and_then(Value::as_str)
                .filter(|model| !model.trim().is_empty())
                .map(str::to_owned)
        } else {
            None
        };
        record_preview(&mut parsed, role, &text);
        messages.push(RawMessage {
            role,
            text,
            timestamp_ms,
            model,
            tool_calls,
            tool_results,
        });
    }
    let (turns, model) = build_turns(&messages, fallback_ms);
    parsed.turns = turns;
    parsed.model = model;
    parsed
}

fn parse_codex_transcript(text: &str, fallback_ms: i64) -> ParsedTranscript {
    let mut parsed = ParsedTranscript::default();
    let mut messages = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let record_type = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let timestamp_ms = value
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_iso8601_ms);
        record_timestamp(&mut parsed, timestamp_ms);
        let Some(payload) = value.get("payload") else {
            continue;
        };
        match record_type {
            "session_meta" => {
                if let Some(payload_timestamp) = payload
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .and_then(parse_iso8601_ms)
                {
                    record_timestamp(&mut parsed, Some(payload_timestamp));
                }
                if parsed.cwd.is_none() {
                    parsed.cwd = payload
                        .get("cwd")
                        .and_then(Value::as_str)
                        .or_else(|| value.get("cwd").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|cwd| !cwd.is_empty())
                        .map(str::to_owned);
                }
                if parsed.branch.is_none() {
                    parsed.branch = payload
                        .get("git")
                        .and_then(Value::as_object)
                        .and_then(|git| git.get("branch"))
                        .and_then(Value::as_str)
                        .or_else(|| {
                            value
                                .get("git")
                                .and_then(Value::as_object)
                                .and_then(|git| git.get("branch"))
                                .and_then(Value::as_str)
                        })
                        .map(str::trim)
                        .filter(|branch| !branch.is_empty())
                        .map(str::to_owned);
                }
            }
            "response_item" => match payload
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default()
            {
                "message" => {
                    let role = match payload.get("role").and_then(Value::as_str) {
                        Some("user") => Role::User,
                        Some("assistant") => Role::Assistant,
                        _ => continue,
                    };
                    let text = extract_content_text(payload.get("content"));
                    if text.trim().is_empty() {
                        continue;
                    }
                    if role == Role::User && is_injected_harness_text(&text) {
                        continue;
                    }
                    let model = payload
                        .get("model")
                        .and_then(Value::as_str)
                        .filter(|model| !model.trim().is_empty())
                        .map(str::to_owned);
                    append_codex_message(
                        &mut parsed,
                        &mut messages,
                        role,
                        text,
                        timestamp_ms,
                        model,
                    );
                }
                "function_call" | "local_shell_call" | "custom_tool_call" => {
                    if let Some(call) = codex_tool_call(payload) {
                        messages.push(RawMessage {
                            role: Role::Assistant,
                            text: String::new(),
                            timestamp_ms,
                            model: None,
                            tool_calls: vec![call],
                            tool_results: Vec::new(),
                        });
                    }
                }
                "function_call_output" | "custom_tool_call_output" => {
                    if let Some(result) = codex_tool_result(payload, timestamp_ms) {
                        messages.push(RawMessage {
                            role: Role::User,
                            text: String::new(),
                            timestamp_ms,
                            model: None,
                            tool_calls: Vec::new(),
                            tool_results: vec![result],
                        });
                    }
                }
                _ => continue,
            },
            "event_msg" => {
                let role = match payload.get("type").and_then(Value::as_str) {
                    Some("user_message") => Role::User,
                    Some("agent_message") => Role::Assistant,
                    _ => continue,
                };
                let Some(text) = payload_message_text(payload) else {
                    continue;
                };
                if text.trim().is_empty() {
                    continue;
                }
                if role == Role::User && is_injected_harness_text(&text) {
                    continue;
                }
                append_codex_message(&mut parsed, &mut messages, role, text, timestamp_ms, None);
            }
            _ => continue,
        }
    }
    let (turns, model) = build_turns(&messages, fallback_ms);
    parsed.turns = turns;
    parsed.model = model;
    parsed
}

fn record_timestamp(parsed: &mut ParsedTranscript, timestamp_ms: Option<i64>) {
    if let Some(timestamp_ms) = timestamp_ms {
        parsed.last_timestamp_ms = Some(
            parsed
                .last_timestamp_ms
                .map_or(timestamp_ms, |current| current.max(timestamp_ms)),
        );
    }
}

fn record_preview(parsed: &mut ParsedTranscript, role: Role, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    if role == Role::User && parsed.first_prompt.is_none() {
        parsed.first_prompt = Some(truncate_with_ellipsis(trimmed, MAX_FIRST_PROMPT_CHARS));
    }
    let role_name = match role {
        Role::User => "user",
        Role::Assistant => "assistant",
    };
    if parsed.preview_messages.len() >= PREVIEW_MESSAGE_LIMIT {
        let overflow = parsed.preview_messages.len() + 1 - PREVIEW_MESSAGE_LIMIT;
        parsed.preview_messages.drain(..overflow);
    }
    parsed.preview_messages.push(AgentSessionPreviewMessage {
        role: role_name.to_owned(),
        text: truncate_with_ellipsis(trimmed, MAX_PREVIEW_MESSAGE_CHARS),
    });
}

fn truncate_with_ellipsis(text: &str, limit: usize) -> String {
    if limit == 0 {
        return String::new();
    }
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(limit).collect();
    if chars.next().is_none() {
        return prefix;
    }
    let mut truncated: String = prefix.chars().take(limit - 1).collect();
    truncated.push('…');
    truncated
}

fn is_injected_harness_text(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with("# AGENTS.md instructions")
        || trimmed.starts_with("<environment_context>")
        || trimmed.starts_with("<permissions instructions>")
        || trimmed.starts_with("<user_instructions>")
        || trimmed.contains("<environment_context>")
}

fn normalize_message_text(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn find_duplicate_message(
    messages: &[RawMessage],
    role: Role,
    normalized: &str,
    timestamp_ms: Option<i64>,
) -> Option<usize> {
    const WINDOW: usize = 4;
    let start = messages.len().saturating_sub(WINDOW);
    for (index, previous) in messages.iter().enumerate().skip(start).rev() {
        if previous.role != role || normalize_message_text(&previous.text) != normalized {
            continue;
        }
        match (previous.timestamp_ms, timestamp_ms) {
            (Some(left), Some(right)) => {
                if left.abs_diff(right) <= CROSS_FAMILY_DEDUP_WINDOW_MS as u64 {
                    return Some(index);
                }
            }
            _ => {
                if index + 1 == messages.len() {
                    return Some(index);
                }
            }
        }
    }
    None
}

fn append_codex_message(
    parsed: &mut ParsedTranscript,
    messages: &mut Vec<RawMessage>,
    role: Role,
    text: String,
    timestamp_ms: Option<i64>,
    mut model: Option<String>,
) {
    let normalized = normalize_message_text(&text);
    if !normalized.is_empty()
        && let Some(index) = find_duplicate_message(messages, role, &normalized, timestamp_ms)
    {
        let previous = &mut messages[index];
        if previous.model.is_none() {
            previous.model = model.take();
        }
        if previous.timestamp_ms.is_none() {
            previous.timestamp_ms = timestamp_ms;
        }
        return;
    }
    record_preview(parsed, role, &text);
    messages.push(RawMessage {
        role,
        text,
        timestamp_ms,
        model,
        tool_calls: Vec::new(),
        tool_results: Vec::new(),
    });
}

fn claude_title_hint(value: &Value) -> Option<String> {
    for container in [Some(value), value.get("message"), value.get("payload")]
        .into_iter()
        .flatten()
    {
        for key in ["customTitle", "aiTitle"] {
            if let Some(title) = container
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|title| !title.is_empty())
            {
                return Some(title.to_owned());
            }
        }
    }
    None
}

fn extract_claude_tool_calls(content: Option<&Value>) -> Vec<ToolCallEvent> {
    let Some(Value::Array(blocks)) = content else {
        return Vec::new();
    };
    blocks
        .iter()
        .filter_map(|block| {
            if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                return None;
            }
            let name = block
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())?;
            let input = block.get("input").and_then(summarize_tool_input);
            let id = block
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .map(str::to_owned);
            Some(ToolCallEvent {
                id,
                name: name.to_owned(),
                input,
            })
        })
        .collect()
}

fn extract_claude_tool_results(
    content: Option<&Value>,
    timestamp_ms: Option<i64>,
) -> Vec<ToolResultEvent> {
    let Some(Value::Array(blocks)) = content else {
        return Vec::new();
    };
    blocks
        .iter()
        .filter_map(|block| {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                return None;
            }
            let output = extract_content_text(block.get("content").or_else(|| block.get("output")));
            let output = output.trim();
            if output.is_empty() {
                return None;
            }
            let id = block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .map(str::to_owned);
            Some(ToolResultEvent {
                id,
                output: output.to_owned(),
                timestamp_ms,
            })
        })
        .collect()
}

fn codex_tool_call(payload: &Value) -> Option<ToolCallEvent> {
    let call_type = payload.get("type").and_then(Value::as_str)?;
    let (default_name, input_value) = match call_type {
        "function_call" => ("function_call", payload.get("arguments")),
        "local_shell_call" => (
            "local_shell",
            payload.get("action").or_else(|| payload.get("arguments")),
        ),
        "custom_tool_call" => ("custom_tool", payload.get("input")),
        _ => return None,
    };
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(default_name);
    let input = input_value.and_then(summarize_tool_input);
    let id = payload
        .get("call_id")
        .and_then(Value::as_str)
        .or_else(|| payload.get("id").and_then(Value::as_str))
        .filter(|id| !id.trim().is_empty())
        .map(str::to_owned);
    Some(ToolCallEvent {
        id,
        name: name.to_owned(),
        input,
    })
}

fn codex_tool_result(payload: &Value, timestamp_ms: Option<i64>) -> Option<ToolResultEvent> {
    let output = value_to_text(payload.get("output").or_else(|| payload.get("content"))?);
    let output = output.trim();
    if output.is_empty() {
        return None;
    }
    let id = payload
        .get("call_id")
        .and_then(Value::as_str)
        .or_else(|| payload.get("custom_tool_call_id").and_then(Value::as_str))
        .filter(|id| !id.trim().is_empty())
        .map(str::to_owned);
    Some(ToolResultEvent {
        id,
        output: output.to_owned(),
        timestamp_ms,
    })
}

fn summarize_tool_input(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
                && (parsed.is_object() || parsed.is_array())
            {
                return summarize_tool_input(&parsed);
            }
            Some(bound_tool_text(trimmed))
        }
        Value::Object(object) => {
            const KEYS: [&str; 7] = [
                "command",
                "cmd",
                "file_path",
                "path",
                "pattern",
                "query",
                "description",
            ];
            for key in KEYS {
                let Some(found) = object.get(key) else {
                    continue;
                };
                if found.is_null() {
                    continue;
                }
                if let Some(text) = found.as_str() {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        return Some(bound_tool_text(trimmed));
                    }
                    continue;
                }
                if let Ok(serialized) = serde_json::to_string(found) {
                    return Some(bound_tool_text(&serialized));
                }
            }
            if object.is_empty() {
                None
            } else {
                serde_json::to_string(value)
                    .ok()
                    .map(|text| bound_tool_text(&text))
            }
        }
        other => serde_json::to_string(other)
            .ok()
            .filter(|text| !text.is_empty())
            .map(|text| bound_tool_text(&text)),
    }
}

fn value_to_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                match item {
                    Value::String(text) => {
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            parts.push(trimmed.to_owned());
                        }
                    }
                    other => {
                        let extracted = extract_content_text(Some(other));
                        if !extracted.trim().is_empty() {
                            parts.push(extracted);
                        } else if let Ok(serialized) = serde_json::to_string(other) {
                            parts.push(serialized);
                        }
                    }
                }
            }
            parts.join("\n")
        }
        Value::Object(_) => {
            let extracted = extract_content_text(Some(value));
            if !extracted.trim().is_empty() {
                extracted
            } else {
                serde_json::to_string(value).unwrap_or_default()
            }
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn bound_tool_text(text: &str) -> String {
    first_chars(text, MAX_TOOL_TEXT_CHARS)
}

fn extract_content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| {
                let kind = block.get("type").and_then(Value::as_str)?;
                if kind == "text" || kind == "input_text" || kind == "output_text" {
                    block.get("text").and_then(Value::as_str)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::Object(object)) => object
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

fn payload_message_text(payload: &Value) -> Option<String> {
    if let Some(Value::String(message)) = payload.get("message") {
        return Some(message.clone());
    }
    if let Some(value) = payload.get("text") {
        if let Value::String(text) = value {
            return Some(text.clone());
        }
        let text = extract_content_text(Some(value));
        if !text.is_empty() {
            return Some(text);
        }
    }
    if let Some(message) = payload.get("message") {
        let text = extract_content_text(Some(message));
        if !text.is_empty() {
            return Some(text);
        }
    }
    None
}

fn build_turns(
    messages: &[RawMessage],
    fallback_ms: i64,
) -> (Vec<AgentHistoryTurn>, Option<String>) {
    let mut turns = Vec::new();
    let mut pending: Option<PendingTurn> = None;
    let mut model: Option<String> = None;

    for message in messages {
        match message.role {
            Role::User => {
                if !message.tool_results.is_empty()
                    && let Some(turn) = pending.as_mut()
                {
                    for result in &message.tool_results {
                        if apply_tool_result(turn, result)
                            && let Some(timestamp) = result.timestamp_ms
                        {
                            turn.finished_at = Some(timestamp);
                        }
                    }
                }
                let text = message.text.trim();
                if text.is_empty() {
                    continue;
                }
                if let Some(turn) = pending.take()
                    && let Some(finished) = finish_turn(turn)
                {
                    turns.push(finished);
                }
                pending = Some(PendingTurn {
                    user_text: text.to_owned(),
                    created_at: message.timestamp_ms.unwrap_or(fallback_ms),
                    assistant_parts: Vec::new(),
                    finished_at: None,
                    tools: Vec::new(),
                    tool_ids: Vec::new(),
                });
            }
            Role::Assistant => {
                if message
                    .model
                    .as_deref()
                    .is_some_and(|model| !model.trim().is_empty())
                {
                    model = message.model.clone();
                }
                if let Some(turn) = pending.as_mut() {
                    for call in &message.tool_calls {
                        let name = call.name.trim();
                        if name.is_empty() {
                            continue;
                        }
                        turn.tools.push(AgentHistoryTool {
                            name: name.to_owned(),
                            input: call.input.clone(),
                            output: None,
                        });
                        turn.tool_ids.push(call.id.clone());
                    }
                }
                let text = message.text.trim();
                if text.is_empty() {
                    continue;
                }
                let Some(turn) = pending.as_mut() else {
                    continue;
                };
                turn.assistant_parts.push(text.to_owned());
                if let Some(timestamp) = message.timestamp_ms {
                    turn.finished_at = Some(timestamp);
                }
            }
        }
    }
    if let Some(turn) = pending
        && let Some(finished) = finish_turn(turn)
    {
        turns.push(finished);
    }
    (turns, model)
}

fn apply_tool_result(turn: &mut PendingTurn, result: &ToolResultEvent) -> bool {
    let by_id = result.id.as_deref().and_then(|id| {
        turn.tool_ids
            .iter()
            .enumerate()
            .find_map(|(index, tool_id)| {
                (tool_id.as_deref() == Some(id) && turn.tools[index].output.is_none())
                    .then_some(index)
            })
    });
    let target = by_id.or_else(|| {
        turn.tools
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, tool)| tool.output.is_none().then_some(index))
    });
    let Some(index) = target else {
        return false;
    };
    turn.tools[index].output = Some(bound_tool_text(&result.output));
    true
}

fn finish_turn(pending: PendingTurn) -> Option<AgentHistoryTurn> {
    let user_text = pending.user_text.trim().to_owned();
    if user_text.is_empty() && pending.assistant_parts.is_empty() && pending.tools.is_empty() {
        return None;
    }
    let assistant_text = if pending.assistant_parts.is_empty() {
        None
    } else {
        Some(pending.assistant_parts.join("\n"))
    };
    let has_tool_output = pending.tools.iter().any(|tool| tool.output.is_some());
    let finished_at = if assistant_text.is_some() || has_tool_output {
        pending.finished_at
    } else {
        None
    };
    Some(AgentHistoryTurn {
        user_text,
        assistant_text,
        created_at: pending.created_at,
        finished_at,
        tools: pending.tools,
    })
}

fn session_title(first_user: Option<&str>, source: &str) -> String {
    let Some(text) = first_user else {
        return format!("{source} thread");
    };
    let single_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.is_empty() {
        return format!("{source} thread");
    }
    first_chars(&single_line, MAX_TITLE_CHARS)
        .trim_end()
        .to_owned()
}

fn first_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn project_title(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .to_owned()
}

fn valid_existing_dir(raw: &str) -> Option<String> {
    let path = Path::new(raw);
    if raw.trim().is_empty() || !path.is_absolute() {
        return None;
    }
    let canonical = fs::canonicalize(path).ok()?;
    if !canonical.is_dir() {
        return None;
    }
    Some(canonical.to_string_lossy().to_string())
}

fn read_head_lines(path: &Path, max_bytes: u64, max_lines: usize) -> Vec<String> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    let mut limited = file.take(max_bytes);
    if limited.read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    String::from_utf8_lossy(&bytes)
        .lines()
        .take(max_lines)
        .map(str::to_owned)
        .collect()
}

fn file_mtime_ms(path: &Path) -> Option<i64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_millis() as i64)
}

fn read_bounded_transcript(path: &Path) -> Result<String, String> {
    let file = File::open(path)
        .map_err(|error| format!("transcriptUnreadable: {}: {error}", path.display()))?;
    let mut bytes = Vec::new();
    let mut limited = file.take(IMPORT_READ_BYTES.saturating_add(1));
    limited
        .read_to_end(&mut bytes)
        .map_err(|error| format!("transcriptUnreadable: {}: {error}", path.display()))?;
    if bytes.len() as u64 > IMPORT_READ_BYTES {
        return Err(format!(
            "transcriptUnreadable: {} exceeds {} bytes",
            path.display(),
            IMPORT_READ_BYTES
        ));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn absolute_path_string(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    });
    resolved.to_string_lossy().to_string()
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_owned()
}

fn resolve_git_dir(project_path: &Path) -> Option<PathBuf> {
    let dot_git = project_path.join(".git");
    if dot_git.is_dir() {
        Some(dot_git)
    } else if dot_git.is_file() {
        let content = fs::read_to_string(&dot_git).ok()?;
        let raw = content
            .lines()
            .find_map(|line| line.trim().strip_prefix("gitdir:"))?
            .trim();
        let path = PathBuf::from(raw);
        if path.is_absolute() {
            Some(path)
        } else {
            Some(project_path.join(path))
        }
    } else {
        None
    }
}

fn git_branch(project_path: &Path) -> Option<String> {
    let git_dir = resolve_git_dir(project_path)?;
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    let reference = head.strip_prefix("ref:")?.trim();
    let branch = reference.strip_prefix("refs/heads/").unwrap_or(reference);
    if branch.is_empty() {
        None
    } else {
        Some(branch.to_owned())
    }
}

fn git_origin_repo(project_path: &Path) -> Option<String> {
    let git_dir = resolve_git_dir(project_path)?;
    let config = fs::read_to_string(git_dir.join("config")).ok()?;
    let url = origin_url_from_config(&config)?;
    normalize_repo_url(&url)
}

fn origin_url_from_config(config: &str) -> Option<String> {
    let mut in_origin = false;
    for raw in config.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            let inner = &line[1..line.len() - 1];
            let mut parts = inner.split_whitespace();
            in_origin = parts
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case("remote"))
                && parts
                    .next()
                    .is_some_and(|name| name.trim_matches('"').eq_ignore_ascii_case("origin"));
            continue;
        }
        if !in_origin {
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
        {
            let value = value.trim().trim_matches('"');
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    None
}

fn normalize_repo_url(raw: &str) -> Option<String> {
    let value = raw.trim().trim_end_matches('/');
    if value.is_empty() {
        return None;
    }
    if let Some(index) = value.find("://") {
        let rest = &value[index + 3..];
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, path),
            None => (rest, ""),
        };
        let authority = authority
            .rsplit_once('@')
            .map(|(_, host)| host)
            .unwrap_or(authority);
        let host = if let Some(stripped) = authority.strip_prefix('[') {
            stripped.split(']').next().unwrap_or(authority)
        } else {
            authority.split(':').next().unwrap_or(authority)
        };
        let path = path.trim_end_matches('/').trim_end_matches(".git");
        if host.is_empty() || path.is_empty() {
            return None;
        }
        return Some(format!("{host}/{path}"));
    }
    if let Some(colon_index) = value.find(':') {
        let (left, right) = value.split_at(colon_index);
        let right = &right[1..];
        if !left.contains('/') && !right.starts_with('/') {
            let host = left.rsplit_once('@').map(|(_, host)| host).unwrap_or(left);
            let path = right.trim_end_matches('/').trim_end_matches(".git");
            if !host.is_empty() && !path.is_empty() {
                return Some(format!("{host}/{path}"));
            }
        }
    }
    let path = value
        .trim_start_matches("./")
        .trim_matches('/')
        .trim_end_matches(".git");
    if path.is_empty() {
        None
    } else {
        Some(path.to_owned())
    }
}

/// Parse an ISO-8601 UTC timestamp with an optional fractional part and offset.
///
/// The parser works on bytes and requires ASCII digits at every fixed-width position, so any
/// malformed or non-ASCII input returns `None` without slicing across character boundaries.
fn parse_iso8601_ms(raw: &str) -> Option<i64> {
    let text = raw.trim();
    let bytes = text.as_bytes();
    if bytes.len() < 19
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year = parse_ascii_u32(&bytes[0..4])? as i64;
    let month = parse_ascii_u32(&bytes[5..7])?;
    let day = parse_ascii_u32(&bytes[8..10])?;
    let hour = parse_ascii_u32(&bytes[11..13])? as i64;
    let minute = parse_ascii_u32(&bytes[14..16])? as i64;
    let second = parse_ascii_u32(&bytes[17..19])? as i64;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut index = 19;
    let mut millis = 0i64;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let start = index;
        while bytes.get(index).is_some_and(|byte| byte.is_ascii_digit()) {
            index += 1;
        }
        if index == start {
            return None;
        }
        for position in 0..3 {
            let digit = bytes
                .get(start + position)
                .filter(|byte| byte.is_ascii_digit())
                .map_or(0, |byte| i64::from(byte - b'0'));
            millis = millis * 10 + digit;
        }
    }

    let rest = &bytes[index..];
    let offset_minutes = if rest.is_empty() || rest == b"Z" || rest == b"z" {
        0
    } else if rest.len() == 6 && (rest[0] == b'+' || rest[0] == b'-') && rest[3] == b':' {
        let sign = if rest[0] == b'-' { -1i64 } else { 1i64 };
        let hours = parse_ascii_u32(&rest[1..3])? as i64;
        let minutes = parse_ascii_u32(&rest[4..6])? as i64;
        if hours > 23 || minutes > 59 {
            return None;
        }
        sign * (hours * 60 + minutes)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    Some(seconds * 1_000 + millis - offset_minutes * 60_000)
}

fn parse_ascii_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let mut value = 0u32;
    for byte in bytes {
        value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
    }
    Some(value)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month = month as i64;
    let day = day as i64;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn temp_home() -> tempfile::TempDir {
        tempfile::tempdir().expect("temp dir")
    }

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("parent dir");
        }
        fs::write(path, content).expect("write fixture");
    }

    #[test]
    fn parses_iso8601_utc_timestamps() {
        assert_eq!(parse_iso8601_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_iso8601_ms("2026-11-20T07:16:05.376Z"),
            Some(1_795_158_965_376)
        );
        assert_eq!(
            parse_iso8601_ms("2026-11-20T08:16:05+01:00"),
            Some(1_795_158_965_000)
        );
        assert_eq!(parse_iso8601_ms("not-a-timestamp"), None);
    }

    #[test]
    fn scans_and_reads_claude_and_codex_histories_with_git_repo() {
        let home = temp_home();
        let project = home.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let canonical_project = fs::canonicalize(&project).expect("canonical project");
        write(
            &canonical_project.join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n[remote \"origin\"]\n\turl = git@github.com:owner/repo.git\n",
        );

        let claude_projects = home.path().join(".claude/projects");
        let claude_file = claude_projects.join("-repo").join("claude-session.jsonl");
        let claude_content = format!(
            concat!(
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"claude-session\",\"timestamp\":\"2026-11-20T07:16:05.000Z\",\"message\":{{\"role\":\"user\",\"content\":\"  Hello   claude\\nworld \"}}}}\n",
                "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"claude-session\",\"timestamp\":\"2026-11-20T07:16:06.000Z\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-sonnet\",\"content\":[{{\"type\":\"text\",\"text\":\"Hi\"}},{{\"type\":\"tool_use\",\"name\":\"x\"}},{{\"type\":\"text\",\"text\":\"there\"}}]}}}}\n",
                "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"claude-session\",\"timestamp\":\"2026-11-20T07:16:07.000Z\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"More\"}}]}}}}\n"
            ),
            canonical_project.display(),
            canonical_project.display(),
            canonical_project.display()
        );
        write(&claude_file, &claude_content);
        // Subdirectories must not be scanned for Claude sessions.
        write(
            &claude_projects
                .join("-repo")
                .join("subagents")
                .join("nested.jsonl"),
            &claude_content,
        );

        let codex_sessions = home.path().join(".codex/sessions/2026/11/20");
        let codex_file = codex_sessions.join("rollout.jsonl");
        let codex_content = format!(
            concat!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"codex-session\",\"cwd\":\"{}\",\"timestamp\":\"2026-11-21T08:00:00Z\"}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:01Z\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"Codex question\"}}]}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:02Z\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"Codex answer\"}}]}}}}\n",
                "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call_output\",\"output\":\"ignored\"}}}}\n",
                "{{\"type\":\"event_msg\",\"timestamp\":\"2026-11-21T08:00:03Z\",\"payload\":{{\"type\":\"user_message\",\"message\":\"Second question\"}}}}\n",
                "{{\"type\":\"event_msg\",\"timestamp\":\"2026-11-21T08:00:04Z\",\"payload\":{{\"type\":\"agent_message\",\"text\":\"Second answer\"}}}}\n"
            ),
            canonical_project.display()
        );
        write(&codex_file, &codex_content);

        let scan =
            scan_agent_sessions_with_roots(&claude_projects, &home.path().join(".codex/sessions"));
        assert!(!scan.truncated);
        assert_eq!(scan.candidates.len(), 1);
        let candidate = &scan.candidates[0];
        assert_eq!(candidate.path, canonical_project.to_string_lossy());
        assert_eq!(candidate.title, "repo");
        assert_eq!(
            candidate.sources,
            vec!["claude".to_owned(), "codex".to_owned()]
        );
        assert_eq!(candidate.thread_count, 2);
        assert_eq!(candidate.repo.as_deref(), Some("github.com/owner/repo"));
        assert!(candidate.last_active_at.is_some());

        let read = read_agent_sessions_with_roots(
            &claude_projects,
            &home.path().join(".codex/sessions"),
            &canonical_project,
            &candidate.sources,
        );
        assert!(!read.truncated);
        assert_eq!(read.skipped_sessions, 0);
        let claude_session = read
            .sessions
            .iter()
            .find(|session| session.source == SOURCE_CLAUDE)
            .expect("claude session");
        assert_eq!(claude_session.session_id, "claude-session");
        assert_eq!(claude_session.model.as_deref(), Some("claude-sonnet"));
        assert_eq!(claude_session.title, "Hello claude world");
        assert_eq!(claude_session.turns.len(), 1);
        assert_eq!(claude_session.turns[0].user_text, "Hello   claude\nworld");
        assert_eq!(
            claude_session.turns[0].assistant_text.as_deref(),
            Some("Hi\nthere\nMore")
        );
        assert_eq!(claude_session.turns[0].created_at, 1_795_158_965_000);
        assert_eq!(claude_session.turns[0].finished_at, Some(1_795_158_967_000));

        let codex_session = read
            .sessions
            .iter()
            .find(|session| session.source == SOURCE_CODEX)
            .expect("codex session");
        assert_eq!(codex_session.session_id, "codex-session");
        assert_eq!(codex_session.model.as_deref(), Some("imported"));
        assert_eq!(codex_session.title, "Codex question");
        assert_eq!(codex_session.turns.len(), 2);
        assert_eq!(codex_session.turns[0].user_text, "Codex question");
        assert_eq!(
            codex_session.turns[0].assistant_text.as_deref(),
            Some("Codex answer")
        );
        assert_eq!(codex_session.turns[1].user_text, "Second question");
        assert_eq!(
            codex_session.turns[1].assistant_text.as_deref(),
            Some("Second answer")
        );
    }

    #[test]
    fn scan_groups_projects_and_skips_missing_or_relative_cwds() {
        let home = temp_home();
        let exists = home.path().join("exists");
        fs::create_dir_all(&exists).expect("project dir");
        let canonical_exists = fs::canonicalize(&exists).expect("canonical");

        let claude_projects = home.path().join(".claude/projects");
        write(
            &claude_projects.join("a").join("one.jsonl"),
            &format!(
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"s1\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"message\":{{\"role\":\"user\",\"content\":\"one\"}}}}\n",
                canonical_exists.display()
            ),
        );
        write(
            &claude_projects.join("b").join("missing.jsonl"),
            "{\"type\":\"user\",\"cwd\":\"/definitely/not/a/real/braid/path\",\"sessionId\":\"s2\",\"message\":{\"role\":\"user\",\"content\":\"two\"}}\n",
        );
        write(
            &claude_projects.join("c").join("relative.jsonl"),
            "{\"type\":\"user\",\"cwd\":\"relative/path\",\"sessionId\":\"s3\",\"message\":{\"role\":\"user\",\"content\":\"three\"}}\n",
        );
        write(
            &claude_projects.join("d").join("nocwd.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"s4\",\"message\":{\"role\":\"user\",\"content\":\"four\"}}\n",
        );

        let scan =
            scan_agent_sessions_with_roots(&claude_projects, &home.path().join(".codex/sessions"));
        assert_eq!(scan.candidates.len(), 1);
        assert_eq!(scan.candidates[0].path, canonical_exists.to_string_lossy());
        assert_eq!(scan.candidates[0].sources, vec!["claude".to_owned()]);
        assert_eq!(scan.candidates[0].thread_count, 1);
        assert_eq!(scan.candidates[0].repo, None);
    }

    #[test]
    fn read_caps_session_size_and_turns() {
        let home = temp_home();
        let project = home.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let canonical_project = fs::canonicalize(&project).expect("canonical");
        let claude_projects = home.path().join(".claude/projects");

        let mut huge = String::new();
        huge.push_str(&format!(
            "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"huge\",\"message\":{{\"role\":\"user\",\"content\":\"x\"}}}}\n",
            canonical_project.display()
        ));
        huge.push_str(&" ".repeat(8 * 1024 * 1024));
        write(&claude_projects.join("p").join("huge.jsonl"), &huge);

        let mut many_turns = String::new();
        for index in 0..205 {
            many_turns.push_str(&format!(
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"many\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"message\":{{\"role\":\"user\",\"content\":\"q{index}\"}}}}\n",
                canonical_project.display()
            ));
            many_turns.push_str(&format!(
                "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"many\",\"message\":{{\"role\":\"assistant\",\"content\":\"a{index}\"}}}}\n",
                canonical_project.display()
            ));
        }
        write(&claude_projects.join("p").join("many.jsonl"), &many_turns);

        let read = read_agent_sessions_with_roots(
            &claude_projects,
            &home.path().join(".codex/sessions"),
            &canonical_project,
            &["claude".to_owned()],
        );
        assert_eq!(read.skipped_sessions, 1);
        assert_eq!(read.sessions.len(), 1);
        assert_eq!(read.sessions[0].turns.len(), MAX_TURNS_PER_SESSION);
        assert_eq!(read.skipped_turns, 5);
        assert!(read.truncated);
    }

    #[test]
    fn normalize_repo_url_handles_common_origins() {
        assert_eq!(
            normalize_repo_url("https://github.com/owner/repo.git"),
            Some("github.com/owner/repo".to_owned())
        );
        assert_eq!(
            normalize_repo_url("git@github.com:owner/repo.git"),
            Some("github.com/owner/repo".to_owned())
        );
        assert_eq!(
            normalize_repo_url("ssh://git@github.com/owner/repo.git"),
            Some("github.com/owner/repo".to_owned())
        );
    }
    #[test]
    fn malformed_non_ascii_timestamps_return_none_without_panicking() {
        assert_eq!(parse_iso8601_ms("2026-11-20T07:16:你"), None);
        assert_eq!(parse_iso8601_ms("2026-11-20T07:16:05+你ab"), None);
        assert_eq!(parse_iso8601_ms("2026-11-20T07:16:05.你Z"), None);
        assert_eq!(parse_iso8601_ms("2026-11-20T07:16:0你Z"), None);
    }

    #[test]
    fn malformed_timestamp_falls_back_while_scanning_and_reading() {
        let home = temp_home();
        let project = home.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let canonical_project = fs::canonicalize(&project).expect("canonical");
        let claude_projects = home.path().join(".claude/projects");
        let file = claude_projects.join("p").join("bad-timestamp.jsonl");
        let content = format!(
            concat!(
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"bad-ts\",\"timestamp\":\"2026-11-20T07:16:你\",\"message\":{{\"role\":\"user\",\"content\":\"Question\"}}}}\n",
                "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"bad-ts\",\"timestamp\":\"2026-11-20T07:16:05+你ab\",\"message\":{{\"role\":\"assistant\",\"content\":\"Answer\"}}}}\n"
            ),
            canonical_project.display(),
            canonical_project.display()
        );
        write(&file, &content);
        let fallback = file_mtime_ms(&file).expect("file mtime");

        let scan =
            scan_agent_sessions_with_roots(&claude_projects, &home.path().join(".codex/sessions"));
        assert_eq!(scan.candidates.len(), 1);
        assert_eq!(scan.candidates[0].thread_count, 1);

        let read = read_agent_sessions_with_roots(
            &claude_projects,
            &home.path().join(".codex/sessions"),
            &canonical_project,
            &["claude".to_owned()],
        );
        assert_eq!(read.sessions.len(), 1);
        assert_eq!(read.sessions[0].turns.len(), 1);
        assert_eq!(read.sessions[0].turns[0].user_text, "Question");
        assert_eq!(
            read.sessions[0].turns[0].assistant_text.as_deref(),
            Some("Answer")
        );
        assert_eq!(read.sessions[0].turns[0].created_at, fallback);
        assert_eq!(read.sessions[0].turns[0].finished_at, None);
    }

    #[test]
    fn discovery_cap_retains_most_recent_files() {
        use std::time::{Duration, SystemTime};

        let home = temp_home();
        let old = home.path().join("old.jsonl");
        let middle = home.path().join("middle.jsonl");
        let new = home.path().join("new.jsonl");
        for path in [&old, &middle, &new] {
            fs::write(path, "{}\n").expect("write fixture");
        }
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for (path, seconds) in [(&old, 10u64), (&middle, 20), (&new, 30)] {
            let file = fs::OpenOptions::new()
                .write(true)
                .open(path)
                .expect("open fixture");
            file.set_modified(base + Duration::from_secs(seconds))
                .expect("set mtime");
        }

        let mut files = vec![old.clone(), middle.clone(), new.clone()];
        let truncated = sort_and_truncate_recent(&mut files, 2);
        assert!(truncated);
        assert_eq!(files, vec![new, middle]);
    }

    #[test]
    fn scans_and_reads_claude_session_with_tools_and_metadata() {
        let home = temp_home();
        let project = home.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let canonical_project = fs::canonicalize(&project).expect("canonical");
        let claude_projects = home.path().join(".claude/projects");
        let file = claude_projects.join("-repo").join("claude-tools.jsonl");
        let content = format!(
            concat!(
                "{{\"type\":\"summary\",\"cwd\":\"{}\",\"sessionId\":\"claude-tools\",\"customTitle\":\"My Custom Claude\"}}\n",
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"claude-tools\",\"gitBranch\":\"feature/x\",\"timestamp\":\"2026-11-20T07:16:05.000Z\",\"message\":{{\"role\":\"user\",\"content\":\"  Please fix bug  \"}}}}\n",
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"claude-tools\",\"isMeta\":true,\"timestamp\":\"2026-11-20T07:16:05.500Z\",\"message\":{{\"role\":\"user\",\"content\":\"meta prompt\"}}}}\n",
                "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"claude-tools\",\"timestamp\":\"2026-11-20T07:16:06.000Z\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-sonnet\",\"content\":[{{\"type\":\"thinking\",\"thinking\":\"secret\"}},{{\"type\":\"text\",\"text\":\"Let me check\"}},{{\"type\":\"tool_use\",\"id\":\"toolu-1\",\"name\":\"Bash\",\"input\":{{\"command\":\"ls -la\"}}}}]}}}}\n",
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"claude-tools\",\"timestamp\":\"2026-11-20T07:16:07.000Z\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"toolu-1\",\"content\":[{{\"type\":\"text\",\"text\":\"file.txt\"}}]}}]}}}}\n",
                "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"claude-tools\",\"timestamp\":\"2026-11-20T07:16:08.000Z\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-sonnet\",\"content\":[{{\"type\":\"text\",\"text\":\"Done\"}}]}}}}\n"
            ),
            canonical_project.display(),
            canonical_project.display(),
            canonical_project.display(),
            canonical_project.display(),
            canonical_project.display(),
            canonical_project.display()
        );
        write(&file, &content);
        let subagents = claude_projects
            .join("-repo")
            .join("claude-tools")
            .join("subagents");
        write(&subagents.join("agent-1.jsonl"), "{}\n");
        write(&subagents.join("agent-2.jsonl"), "{}\n");
        write(&subagents.join("ignore.txt"), "x");

        let scan = scan_agent_history_sessions(home.path());
        assert!(!scan.truncated);
        assert_eq!(scan.sessions.len(), 1);
        let candidate = &scan.sessions[0];
        assert_eq!(candidate.key, "claude:claude-tools");
        assert_eq!(candidate.source, SOURCE_CLAUDE);
        assert_eq!(candidate.session_id, "claude-tools");
        assert_eq!(candidate.title, "My Custom Claude");
        assert_eq!(candidate.cwd, canonical_project.to_string_lossy());
        assert_eq!(candidate.branch.as_deref(), Some("feature/x"));
        assert_eq!(candidate.model.as_deref(), Some("claude-sonnet"));
        assert_eq!(candidate.message_count, 1);
        assert_eq!(candidate.subagent_count, 2);
        assert!(candidate.updated_at.unwrap_or_default() >= 1_795_158_968_000);
        let canonical_file = fs::canonicalize(&file).expect("canonical file");
        assert_eq!(candidate.file_path, canonical_file.to_string_lossy());
        assert_eq!(candidate.resume_command, "claude --resume claude-tools");
        assert_eq!(
            candidate.preview_messages,
            vec![
                AgentSessionPreviewMessage {
                    role: "user".to_owned(),
                    text: "Please fix bug".to_owned(),
                },
                AgentSessionPreviewMessage {
                    role: "assistant".to_owned(),
                    text: "Let me check".to_owned(),
                },
                AgentSessionPreviewMessage {
                    role: "assistant".to_owned(),
                    text: "Done".to_owned(),
                },
            ]
        );
        assert!(candidate.preview_messages.len() <= PREVIEW_MESSAGE_LIMIT);
        assert_eq!(candidate.first_prompt.as_deref(), Some("Please fix bug"));
        assert!(candidate.resumable);

        let read = read_agent_history_session(home.path(), SOURCE_CLAUDE, "claude-tools")
            .expect("read session");
        assert_eq!(read.session.source, SOURCE_CLAUDE);
        assert_eq!(read.session.session_id, "claude-tools");
        assert_eq!(read.session.title, "My Custom Claude");
        assert_eq!(read.session.model.as_deref(), Some("claude-sonnet"));
        assert!(read.session.updated_at > 0);
        assert_eq!(read.session.turns.len(), 1);
        let turn = &read.session.turns[0];
        assert_eq!(turn.user_text, "Please fix bug");
        assert_eq!(turn.assistant_text.as_deref(), Some("Let me check\nDone"));
        assert_eq!(
            turn.tools,
            vec![AgentHistoryTool {
                name: "Bash".to_owned(),
                input: Some("ls -la".to_owned()),
                output: Some("file.txt".to_owned()),
            }]
        );
        assert_eq!(read.branch.as_deref(), Some("feature/x"));
        assert_eq!(read.first_prompt.as_deref(), Some("Please fix bug"));
        assert_eq!(read.preview_messages, candidate.preview_messages);
        assert_eq!(read.subagent_count, 2);
        assert_eq!(read.file_path, candidate.file_path);
        assert_eq!(read.resume_command, "claude --resume claude-tools");

        let from_path = read_agent_history_session_from_path(&file, SOURCE_CLAUDE, "claude-tools")
            .expect("read from path");
        assert_eq!(from_path.session.turns, read.session.turns);
    }

    #[test]
    fn scans_and_reads_codex_session_with_tool_calls() {
        let home = temp_home();
        let project = home.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let canonical_project = fs::canonicalize(&project).expect("canonical");
        let file = home.path().join(".codex/sessions/2026/11/20/rollout.jsonl");
        let content = format!(
            concat!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"codex-tools\",\"cwd\":\"{}\",\"timestamp\":\"2026-11-21T08:00:00Z\",\"git\":{{\"branch\":\"main\"}}}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:01Z\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"Run tests\"}}]}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:02Z\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"model\":\"gpt-5\",\"content\":[{{\"type\":\"output_text\",\"text\":\"Running\"}}]}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:03Z\",\"payload\":{{\"type\":\"function_call\",\"name\":\"shell\",\"arguments\":\"{{\\\"command\\\":\\\"cargo test\\\"}}\",\"call_id\":\"call-1\"}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:04Z\",\"payload\":{{\"type\":\"function_call_output\",\"call_id\":\"call-1\",\"output\":\"tests passed\"}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:05Z\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"model\":\"gpt-5\",\"content\":[{{\"type\":\"output_text\",\"text\":\"All good\"}}]}}}}\n"
            ),
            canonical_project.display()
        );
        write(&file, &content);

        let scan = scan_agent_history_sessions(home.path());
        assert!(!scan.truncated);
        assert_eq!(scan.sessions.len(), 1);
        let candidate = &scan.sessions[0];
        assert_eq!(candidate.key, "codex:codex-tools");
        assert_eq!(candidate.source, SOURCE_CODEX);
        assert_eq!(candidate.title, "Run tests");
        assert_eq!(candidate.branch.as_deref(), Some("main"));
        assert_eq!(candidate.model.as_deref(), Some("gpt-5"));
        assert_eq!(candidate.message_count, 1);
        assert_eq!(candidate.subagent_count, 0);
        assert_eq!(candidate.resume_command, "codex resume codex-tools");
        assert_eq!(candidate.first_prompt.as_deref(), Some("Run tests"));
        assert!(candidate.resumable);
        assert_eq!(candidate.preview_messages.len(), 3);
        assert_eq!(candidate.preview_messages[2].text, "All good");

        let read =
            read_agent_history_session(home.path(), SOURCE_CODEX, "codex-tools").expect("read");
        assert_eq!(read.session.turns.len(), 1);
        let turn = &read.session.turns[0];
        assert_eq!(turn.user_text, "Run tests");
        assert_eq!(turn.assistant_text.as_deref(), Some("Running\nAll good"));
        assert_eq!(
            turn.tools,
            vec![AgentHistoryTool {
                name: "shell".to_owned(),
                input: Some("cargo test".to_owned()),
                output: Some("tests passed".to_owned()),
            }]
        );
        assert_eq!(read.branch.as_deref(), Some("main"));
        assert_eq!(read.resume_command, "codex resume codex-tools");
    }

    #[test]
    fn empty_and_missing_sessions_are_reported_explicitly() {
        let home = temp_home();
        let project = home.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let canonical_project = fs::canonicalize(&project).expect("canonical");
        let claude_projects = home.path().join(".claude/projects");
        let file = claude_projects.join("-repo").join("empty-claude.jsonl");
        let content = format!(
            "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"empty-claude\",\"message\":{{\"role\":\"assistant\",\"content\":[]}}}}\n",
            canonical_project.display()
        );
        write(&file, &content);

        let scan = scan_agent_history_sessions(home.path());
        assert_eq!(scan.sessions.len(), 1);
        assert_eq!(scan.sessions[0].message_count, 0);
        assert!(!scan.sessions[0].resumable);

        let empty_error = read_agent_history_session(home.path(), SOURCE_CLAUDE, "empty-claude")
            .expect_err("empty session must error");
        assert!(empty_error.contains("transcriptEmpty"), "{empty_error}");

        let missing_claude =
            read_agent_history_session(home.path(), SOURCE_CLAUDE, "missing-session")
                .expect_err("missing claude session must error");
        assert!(
            missing_claude.contains("transcriptNotFound"),
            "{missing_claude}"
        );

        let missing_codex = read_agent_history_session(home.path(), SOURCE_CODEX, "missing-codex")
            .expect_err("missing codex session must error");
        assert!(
            missing_codex.contains("transcriptNotFound"),
            "{missing_codex}"
        );
    }

    #[test]
    fn session_preview_keeps_last_five_text_messages() {
        let home = temp_home();
        let project = home.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let canonical_project = fs::canonicalize(&project).expect("canonical");
        let file = home
            .path()
            .join(".claude/projects/-repo/preview-bound.jsonl");
        let mut content = String::new();
        for index in 1..=3 {
            content.push_str(&format!(
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"preview-bound\",\"timestamp\":\"2026-11-20T07:16:0{}.000Z\",\"message\":{{\"role\":\"user\",\"content\":\"q{index}\"}}}}\n",
                canonical_project.display(),
                index * 2 - 1
            ));
            content.push_str(&format!(
                "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"preview-bound\",\"timestamp\":\"2026-11-20T07:16:0{}.000Z\",\"message\":{{\"role\":\"assistant\",\"content\":\"a{index}\"}}}}\n",
                canonical_project.display(),
                index * 2
            ));
        }
        write(&file, &content);

        let scan = scan_agent_history_sessions(home.path());
        assert_eq!(scan.sessions.len(), 1);
        let candidate = &scan.sessions[0];
        assert_eq!(candidate.message_count, 3);
        assert_eq!(candidate.preview_messages.len(), PREVIEW_MESSAGE_LIMIT);
        assert_eq!(candidate.preview_messages[0].text, "a1");
        assert_eq!(
            candidate
                .preview_messages
                .last()
                .map(|message| message.text.as_str()),
            Some("a3")
        );
        assert_eq!(candidate.first_prompt.as_deref(), Some("q1"));
    }

    #[test]
    fn session_scan_reports_truncation_at_file_cap() {
        let home = temp_home();
        let project = home.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let canonical_project = fs::canonicalize(&project).expect("canonical");
        let claude_projects = home.path().join(".claude/projects");
        let project_dir = claude_projects.join("-repo");
        for index in 0..=MAX_SCANNED_FILES_PER_SOURCE {
            let session_id = format!("session-{index}");
            write(
                &project_dir.join(format!("{session_id}.jsonl")),
                &format!(
                    "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"{session_id}\",\"timestamp\":\"2026-11-20T07:16:05.000Z\",\"message\":{{\"role\":\"user\",\"content\":\"hi {index}\"}}}}\n",
                    canonical_project.display()
                ),
            );
        }
        let scan = scan_agent_history_sessions(home.path());
        assert!(scan.truncated);
        assert_eq!(scan.sessions.len(), MAX_SCANNED_FILES_PER_SOURCE);
    }

    #[test]
    fn codex_skips_injected_harness_context_and_dedupes_cross_family_records() {
        let home = temp_home();
        let project = home.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let canonical_project = fs::canonicalize(&project).expect("canonical");
        let file = home.path().join(".codex/sessions/2026/11/20/rollout.jsonl");
        let agents = "# AGENTS.md instructions\\n\\n<INSTRUCTIONS>Do not leak</INSTRUCTIONS>";
        let environment = "<environment_context>\\n<cwd>/repo</cwd>\\n</environment_context>";
        let permissions = "<permissions instructions>\\nbe careful\\n</permissions instructions>";
        let content = format!(
            concat!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"codex-injected\",\"cwd\":\"{}\",\"timestamp\":\"2026-11-21T08:00:00Z\"}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:01Z\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"{}\"}}]}}}}\n",
                "{{\"type\":\"event_msg\",\"timestamp\":\"2026-11-21T08:00:01Z\",\"payload\":{{\"type\":\"user_message\",\"message\":\"{}\"}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:01Z\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"{}\"}}]}}}}\n",
                "{{\"type\":\"event_msg\",\"timestamp\":\"2026-11-21T08:00:01Z\",\"payload\":{{\"type\":\"user_message\",\"message\":\"{}\"}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:02Z\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"Real question\"}}]}}}}\n",
                "{{\"type\":\"event_msg\",\"timestamp\":\"2026-11-21T08:00:02Z\",\"payload\":{{\"type\":\"user_message\",\"message\":\"Real   question\"}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:03Z\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"model\":\"gpt-5\",\"content\":[{{\"type\":\"output_text\",\"text\":\"Real answer\"}}]}}}}\n",
                "{{\"type\":\"event_msg\",\"timestamp\":\"2026-11-21T08:00:03Z\",\"payload\":{{\"type\":\"agent_message\",\"text\":\"Real answer\"}}}}\n"
            ),
            canonical_project.display(),
            agents,
            agents,
            environment,
            permissions,
        );
        write(&file, &content);

        let scan = scan_agent_history_sessions(home.path());
        assert!(!scan.truncated);
        assert_eq!(scan.sessions.len(), 1);
        let candidate = &scan.sessions[0];
        assert_eq!(candidate.title, "Real question");
        assert_eq!(candidate.first_prompt.as_deref(), Some("Real question"));
        assert_eq!(candidate.model.as_deref(), Some("gpt-5"));
        assert_eq!(candidate.message_count, 1);
        assert!(candidate.resumable);
        assert_eq!(
            candidate.preview_messages,
            vec![
                AgentSessionPreviewMessage {
                    role: "user".to_owned(),
                    text: "Real question".to_owned(),
                },
                AgentSessionPreviewMessage {
                    role: "assistant".to_owned(),
                    text: "Real answer".to_owned(),
                },
            ]
        );

        let read =
            read_agent_history_session(home.path(), SOURCE_CODEX, "codex-injected").expect("read");
        assert_eq!(read.session.turns.len(), 1);
        let turn = &read.session.turns[0];
        assert_eq!(turn.user_text, "Real question");
        assert_eq!(turn.assistant_text.as_deref(), Some("Real answer"));
        assert_eq!(read.first_prompt.as_deref(), Some("Real question"));
        assert_eq!(read.preview_messages, candidate.preview_messages);
    }

    #[test]
    fn content_bounds_truncate_preview_and_first_prompt() {
        let home = temp_home();
        let project = home.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let canonical_project = fs::canonicalize(&project).expect("canonical");
        let file = home.path().join(".codex/sessions/2026/11/20/huge.jsonl");
        let huge = "x".repeat(1_000_000);
        let content = format!(
            concat!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"codex-huge\",\"cwd\":\"{}\",\"timestamp\":\"2026-11-21T08:00:00Z\"}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:01Z\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"{}\"}}]}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:02Z\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"ok\"}}]}}}}\n"
            ),
            canonical_project.display(),
            huge,
        );
        write(&file, &content);

        let scan = scan_agent_history_sessions(home.path());
        assert_eq!(scan.sessions.len(), 1);
        let candidate = &scan.sessions[0];
        assert_eq!(candidate.preview_messages.len(), 2);
        assert!(
            candidate
                .preview_messages
                .iter()
                .all(|message| message.text.chars().count() <= MAX_PREVIEW_MESSAGE_CHARS)
        );
        assert_eq!(
            candidate.preview_messages[0].text.chars().count(),
            MAX_PREVIEW_MESSAGE_CHARS
        );
        assert!(candidate.preview_messages[0].text.ends_with('…'));
        assert_eq!(candidate.preview_messages[1].text, "ok");
        let first_prompt = candidate.first_prompt.as_deref().expect("first prompt");
        assert_eq!(first_prompt.chars().count(), MAX_FIRST_PROMPT_CHARS);
        assert!(first_prompt.ends_with('…'));
        assert!(candidate.title.chars().count() <= MAX_TITLE_CHARS);

        let read = read_agent_history_session(home.path(), SOURCE_CODEX, "codex-huge")
            .expect("read session");
        assert_eq!(
            read.first_prompt
                .as_deref()
                .map(|prompt| prompt.chars().count()),
            Some(MAX_FIRST_PROMPT_CHARS)
        );
        assert!(
            read.preview_messages
                .iter()
                .all(|message| message.text.chars().count() <= MAX_PREVIEW_MESSAGE_CHARS)
        );
        assert_eq!(read.session.turns[0].user_text.chars().count(), 1_000_000);
    }

    #[test]
    fn session_level_paths_cap_turns_at_max_turns_per_session() {
        let home = temp_home();
        let project = home.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let canonical_project = fs::canonicalize(&project).expect("canonical");
        let file = home.path().join(".claude/projects/-repo/many-turns.jsonl");
        let mut content = String::new();
        for index in 0..250 {
            content.push_str(&format!(
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"many-turns\",\"timestamp\":\"2026-11-20T07:16:05.000Z\",\"message\":{{\"role\":\"user\",\"content\":\"q{index}\"}}}}\n",
                canonical_project.display()
            ));
            content.push_str(&format!(
                "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"many-turns\",\"message\":{{\"role\":\"assistant\",\"content\":\"a{index}\"}}}}\n",
                canonical_project.display()
            ));
        }
        write(&file, &content);

        let scan = scan_agent_history_sessions(home.path());
        assert_eq!(scan.sessions.len(), 1);
        assert!(scan.sessions[0].message_count <= MAX_TURNS_PER_SESSION as u32);
        assert_eq!(scan.sessions[0].message_count, MAX_TURNS_PER_SESSION as u32);

        let read = read_agent_history_session(home.path(), SOURCE_CLAUDE, "many-turns")
            .expect("read session");
        assert_eq!(read.session.turns.len(), MAX_TURNS_PER_SESSION);
        assert_eq!(read.session.turns[0].user_text, "q0");
        assert_eq!(
            read.session.turns[MAX_TURNS_PER_SESSION - 1].user_text,
            "q199"
        );
    }

    #[test]
    fn subagent_count_rejects_unsafe_session_ids() {
        let home = temp_home();
        let project = home.path().join("project");
        let thread = project.join("thread.jsonl");
        write(&thread, "{}\n");
        write(&home.path().join("subagents").join("leak.jsonl"), "{}\n");
        write(
            &project.join("safe").join("subagents").join("agent.jsonl"),
            "{}\n",
        );

        assert_eq!(subagent_count(SOURCE_CLAUDE, &thread, ".."), 0);
        assert_eq!(subagent_count(SOURCE_CLAUDE, &thread, "."), 0);
        assert_eq!(subagent_count(SOURCE_CLAUDE, &thread, "../safe"), 0);
        assert_eq!(subagent_count(SOURCE_CLAUDE, &thread, ""), 0);
        assert_eq!(subagent_count(SOURCE_CLAUDE, &thread, "a/b"), 0);
        assert_eq!(subagent_count(SOURCE_CLAUDE, &thread, "a\\b"), 0);
        assert_eq!(subagent_count(SOURCE_CLAUDE, &thread, "a\0b"), 0);
        assert_eq!(subagent_count(SOURCE_CLAUDE, &thread, "safe"), 1);
    }
}
