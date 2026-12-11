//! Read-only discovery of the skills and commands an installed agent loads from disk.
//!
//! Each provider has its own documented directories, file shapes and invocation syntax, so this
//! module owns the mapping from `provider_id` to a bounded filesystem scan and answers the
//! provider-neutral [`AgentExtensionList`] the HTTP layer serves. Nothing here executes a skill,
//! parses a full configuration or writes to disk.
//!
//! Discovery is deliberately narrow: only the locations each agent's official documentation lists
//! are scanned, so `~/.agents/skills` is reported for Codex and OpenCode but never for Claude Code.
//! A project-scoped entry file must resolve inside its source directory, while a user-scoped entry
//! may follow a symlink because the operator placed it there.
//!
//! Frontmatter never hides an entry: `disable-model-invocation` only stops the agent from choosing a
//! skill on its own, while the operator can still type it, so the slash menu keeps listing it.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use braid_protocol::http::{
    AgentExtensionEntry, AgentExtensionKind, AgentExtensionList, AgentExtensionSource,
};

/// Most entries one answer carries.
const MAX_ENTRIES: usize = 200;

/// Deepest grouping directory an OpenCode skill scan descends into.
const SKILL_MAX_DEPTH: usize = 6;

/// Deepest directory a command scan descends into.
const COMMAND_MAX_DEPTH: usize = 4;

/// Largest skill or command file read for its frontmatter.
const MAX_FILE_BYTES: u64 = 128 * 1024;

/// Longest description kept in one entry.
const MAX_DESCRIPTION_CHARS: usize = 1024;

/// Directory names never descended into.
const IGNORED_DIRS: [&str; 3] = [".git", "node_modules", "target"];

/// One discovered extension before ordering and truncation.
#[derive(Clone)]
struct Candidate {
    kind: AgentExtensionKind,
    name: String,
    description: String,
    source: AgentExtensionSource,
    invocation: String,
}

/// Discover the skills and commands the selected agent loads for one project.
///
/// `project_root` bounds every project-scoped source and `home` every user-scoped source. A
/// provider with no documented directories answers `supported: false` instead of an empty success,
/// so the workbench can keep its slash menu closed.
pub fn list_agent_extensions(
    provider_id: &str,
    project_root: Option<&Path>,
    home: Option<&Path>,
) -> AgentExtensionList {
    let mut found = Found::default();
    match provider_id {
        "claude" => {
            // Precedence is personal over project and a skill over a same-named
            // command file, so every command source is scanned before every
            // skill source.
            if let Some(root) = project_root {
                found.commands(
                    &root.join(".claude/commands"),
                    AgentExtensionSource::Project,
                    claude_command_name,
                    "/",
                    COMMAND_MAX_DEPTH,
                );
            }
            if let Some(home) = home {
                found.commands(
                    &home.join(".claude/commands"),
                    AgentExtensionSource::User,
                    claude_command_name,
                    "/",
                    COMMAND_MAX_DEPTH,
                );
            }
            if let Some(root) = project_root {
                found.skills(
                    &root.join(".claude/skills"),
                    AgentExtensionSource::Project,
                    SkillShape::Directory,
                    claude_skill_invocation,
                );
            }
            if let Some(home) = home {
                found.skills(
                    &home.join(".claude/skills"),
                    AgentExtensionSource::User,
                    SkillShape::Directory,
                    claude_skill_invocation,
                );
            }
            found.drop_commands_shadowed_by_skills();
        }
        "codex" => {
            if let Some(root) = project_root {
                found.skills(
                    &root.join(".agents/skills"),
                    AgentExtensionSource::Project,
                    SkillShape::Directory,
                    codex_skill_invocation,
                );
            }
            if let Some(home) = home {
                found.skills(
                    &home.join(".agents/skills"),
                    AgentExtensionSource::User,
                    SkillShape::Directory,
                    codex_skill_invocation,
                );
                // Custom prompts are deprecated but still exposed as slash
                // commands, and Codex only scans the top level.
                found.commands(
                    &home.join(".codex/prompts"),
                    AgentExtensionSource::User,
                    |name| name.to_owned(),
                    "/prompts:",
                    0,
                );
            }
        }
        "opencode" => {
            if let Some(home) = home {
                found.skills(
                    &home.join(".claude/skills"),
                    AgentExtensionSource::User,
                    SkillShape::OpenCode,
                    opencode_skill_invocation,
                );
                found.skills(
                    &home.join(".agents/skills"),
                    AgentExtensionSource::User,
                    SkillShape::OpenCode,
                    opencode_skill_invocation,
                );
                found.skills(
                    &home.join(".config/opencode/skills"),
                    AgentExtensionSource::User,
                    SkillShape::OpenCode,
                    opencode_skill_invocation,
                );
                found.command_dirs(&home.join(".config/opencode"), AgentExtensionSource::User);
            }
            if let Some(root) = project_root {
                found.skills(
                    &root.join(".claude/skills"),
                    AgentExtensionSource::Project,
                    SkillShape::OpenCode,
                    opencode_skill_invocation,
                );
                found.skills(
                    &root.join(".agents/skills"),
                    AgentExtensionSource::Project,
                    SkillShape::OpenCode,
                    opencode_skill_invocation,
                );
                found.skills(
                    &root.join(".opencode/skills"),
                    AgentExtensionSource::Project,
                    SkillShape::OpenCode,
                    opencode_skill_invocation,
                );
                found.command_dirs(&root.join(".opencode"), AgentExtensionSource::Project);
            }
        }
        "antigravity" => {
            if let Some(home) = home {
                found.skills(
                    &home.join(".gemini/skills"),
                    AgentExtensionSource::User,
                    SkillShape::Directory,
                    claude_skill_invocation,
                );
                found.skills(
                    &home.join(".gemini/antigravity-cli/skills"),
                    AgentExtensionSource::User,
                    SkillShape::Directory,
                    claude_skill_invocation,
                );
                found.skills(
                    &home.join(".gemini/config/skills"),
                    AgentExtensionSource::User,
                    SkillShape::Directory,
                    claude_skill_invocation,
                );
            }
            if let Some(root) = project_root {
                found.skills(
                    &root.join(".agent/skills"),
                    AgentExtensionSource::Project,
                    SkillShape::Directory,
                    claude_skill_invocation,
                );
                found.skills(
                    &root.join(".agents/skills"),
                    AgentExtensionSource::Project,
                    SkillShape::Directory,
                    claude_skill_invocation,
                );
            }
        }
        _ => {
            return AgentExtensionList {
                extensions: Vec::new(),
                supported: false,
            };
        }
    }
    found.finish()
}

/// Skill directory shape one provider documents.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SkillShape {
    /// One direct child directory holding `SKILL.md`.
    Directory,
    /// Root-level Markdown skills plus nested `SKILL.md` grouping directories.
    OpenCode,
}

/// Accumulator that keeps the last source seen for each `(kind, name)` pair.
#[derive(Default)]
struct Found {
    entries: HashMap<(AgentExtensionKind, String), Candidate>,
}

impl Found {
    /// Scan command files under `dir`, following the older singular and plural OpenCode names.
    fn command_dirs(&mut self, base: &Path, source: AgentExtensionSource) {
        self.commands(
            &base.join("command"),
            source,
            opencode_command_name,
            "/",
            COMMAND_MAX_DEPTH,
        );
        self.commands(
            &base.join("commands"),
            source,
            opencode_command_name,
            "/",
            COMMAND_MAX_DEPTH,
        );
    }

    /// Scan a command directory recursively; `relative_name` derives the command name.
    fn commands(
        &mut self,
        dir: &Path,
        source: AgentExtensionSource,
        relative_name: fn(&str) -> String,
        prefix: &str,
        max_depth: usize,
    ) {
        let mut files = Vec::new();
        walk_command_files(dir, 0, max_depth, &mut files);
        files.sort();
        for file in files {
            let Some(name) = command_name(dir, &file, relative_name) else {
                continue;
            };
            let Some(frontmatter) = read_frontmatter(&file, source, dir) else {
                continue;
            };
            let description = frontmatter.description.unwrap_or_default();
            self.insert(Candidate {
                kind: AgentExtensionKind::Command,
                invocation: format!("{prefix}{name}"),
                name,
                description,
                source,
            });
        }
    }

    /// Scan one skills directory in the provider's documented shape.
    fn skills(
        &mut self,
        dir: &Path,
        source: AgentExtensionSource,
        shape: SkillShape,
        invocation: fn(&str) -> String,
    ) {
        walk_skills(dir, source, shape, 0, &mut |name, _file, frontmatter| {
            self.insert(Candidate {
                kind: AgentExtensionKind::Skill,
                invocation: invocation(&name),
                name,
                description: frontmatter.description.unwrap_or_default(),
                source,
            });
        });
    }

    /// Drop command files whose name a skill already owns, matching Claude Code.
    fn drop_commands_shadowed_by_skills(&mut self) {
        let skills: HashSet<String> = self
            .entries
            .iter()
            .filter(|((kind, _), _)| *kind == AgentExtensionKind::Skill)
            .map(|((_, name), _)| name.clone())
            .collect();
        self.entries.retain(|(kind, name), _| {
            *kind != AgentExtensionKind::Command || !skills.contains(name)
        });
    }

    /// Keep the newest candidate for one name within its kind.
    fn insert(&mut self, candidate: Candidate) {
        if self.entries.len() >= MAX_ENTRIES * 4 {
            return;
        }
        self.entries
            .insert((candidate.kind, candidate.name.clone()), candidate);
    }

    /// Order skills before commands, then by name, and apply the result ceiling.
    fn finish(self) -> AgentExtensionList {
        let mut candidates: Vec<Candidate> = self.entries.into_values().collect();
        candidates.sort_by(|left, right| {
            kind_rank(left.kind)
                .cmp(&kind_rank(right.kind))
                .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
                .then_with(|| left.name.cmp(&right.name))
        });
        candidates.truncate(MAX_ENTRIES);
        AgentExtensionList {
            extensions: candidates
                .into_iter()
                .map(|candidate| AgentExtensionEntry {
                    kind: candidate.kind,
                    name: candidate.name,
                    description: truncate_description(&candidate.description),
                    source: candidate.source,
                    invocation: candidate.invocation,
                })
                .collect(),
            supported: true,
        }
    }
}

/// Sort key that keeps skills ahead of commands.
fn kind_rank(kind: AgentExtensionKind) -> u8 {
    match kind {
        AgentExtensionKind::Skill => 0,
        _ => 1,
    }
}

/// Claude command names keep parent directories and namespace the leaf with `:`.
fn claude_command_name(relative: &str) -> String {
    match relative.rsplit_once('/') {
        Some((parent, leaf)) => format!("{parent}:{leaf}"),
        None => relative.to_owned(),
    }
}

/// OpenCode command names keep their nested `/` separator.
fn opencode_command_name(relative: &str) -> String {
    relative.to_owned()
}

/// Claude and Codex type a skill as `/name`.
fn claude_skill_invocation(name: &str) -> String {
    format!("/{}", name.replace('/', ":"))
}

/// Codex mentions a skill as `$name`.
fn codex_skill_invocation(name: &str) -> String {
    format!("${name}")
}

/// OpenCode mentions a skill as `@id`.
fn opencode_skill_invocation(name: &str) -> String {
    format!("@{name}")
}

/// Derive a command name from a file inside `root`; `None` outside it.
fn command_name(root: &Path, file: &Path, relative_name: fn(&str) -> String) -> Option<String> {
    let relative = file.strip_prefix(root).ok()?;
    let mut parts: Vec<String> = relative
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(|parent| {
            parent
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let stem = file.file_stem()?.to_string_lossy().into_owned();
    parts.push(stem);
    Some(relative_name(&parts.join("/")))
}

/// Collect `.md` command files under `dir` without crossing hidden or vendored directories.
fn walk_command_files(dir: &Path, depth: usize, max_depth: usize, out: &mut Vec<PathBuf>) {
    if depth > max_depth || out.len() >= MAX_ENTRIES * 2 {
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || IGNORED_DIRS.contains(&name.as_ref()) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            walk_command_files(&path, depth + 1, max_depth, out);
        } else if name.ends_with(".md") && path.is_file() {
            out.push(path);
        }
    }
}

/// Walk a skills directory and report `(name, file, frontmatter)` for every skill found.
fn walk_skills(
    dir: &Path,
    source: AgentExtensionSource,
    shape: SkillShape,
    depth: usize,
    report: &mut dyn FnMut(String, PathBuf, Frontmatter),
) {
    if depth > SKILL_MAX_DEPTH {
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || IGNORED_DIRS.contains(&name.as_ref()) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            let manifest = path.join("SKILL.md");
            if let Some(frontmatter) = read_frontmatter(&manifest, source, dir) {
                // OpenCode derives the skill id from the path; Claude and Codex
                // type the frontmatter name when it is present.
                let skill_name = if shape == SkillShape::OpenCode {
                    name.into_owned()
                } else {
                    frontmatter
                        .name
                        .clone()
                        .unwrap_or_else(|| name.into_owned())
                };
                report(skill_name, manifest, frontmatter);
                continue;
            }
            if shape == SkillShape::OpenCode {
                walk_skills(&path, source, shape, depth + 1, report);
            }
        } else if shape == SkillShape::OpenCode && name.ends_with(".md") && name != "SKILL.md" {
            let Some(frontmatter) = read_frontmatter(&path, source, dir) else {
                continue;
            };
            let skill_name = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            report(skill_name, path, frontmatter);
        }
    }
}

/// Read one skill or command manifest, bounded and confined for project-scoped sources.
fn read_frontmatter(
    path: &Path,
    source: AgentExtensionSource,
    source_root: &Path,
) -> Option<Frontmatter> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return None;
    }
    if source == AgentExtensionSource::Project {
        let root = fs::canonicalize(source_root).ok()?;
        let resolved = fs::canonicalize(path).ok()?;
        if !resolved.starts_with(&root) {
            return None;
        }
    }
    let text = fs::read_to_string(path).ok()?;
    Some(parse_frontmatter(&text))
}

/// Frontmatter fields this module consumes.
#[derive(Default, Clone)]
struct Frontmatter {
    name: Option<String>,
    description: Option<String>,
}

/// Parse the optional leading YAML block for `name` and `description`.
///
/// Only a flat `key: value` form is read; block scalars and unknown keys are ignored, and a missing
/// description falls back to the first non-empty body line.
fn parse_frontmatter(text: &str) -> Frontmatter {
    let mut frontmatter = Frontmatter::default();
    let mut lines = text.lines();
    let has_block = lines.next().is_some_and(|line| line.trim() == "---");
    let mut body_start = 0;
    if has_block {
        for (index, line) in lines.by_ref().enumerate() {
            if line.trim() == "---" {
                body_start = index + 2;
                break;
            }
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let value = unquote(value);
            if value.is_empty() || value == "|" || value == ">" {
                continue;
            }
            match key.trim() {
                "name" if frontmatter.name.is_none() => frontmatter.name = Some(value),
                "description" if frontmatter.description.is_none() => {
                    frontmatter.description = Some(value)
                }
                _ => {}
            }
        }
    }
    if frontmatter.description.is_none() {
        frontmatter.description = text
            .lines()
            .skip(if has_block { body_start } else { 0 })
            .map(|line| line.trim().trim_start_matches('#').trim())
            .find(|line| !line.is_empty())
            .map(str::to_owned);
    }
    frontmatter
}

/// Trim whitespace and one pair of matching quotes around a scalar.
fn unquote(value: &str) -> String {
    let trimmed = value.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' || first == b'\'') && first == last {
            return trimmed[1..trimmed.len() - 1].trim().to_owned();
        }
    }
    trimmed.to_owned()
}

/// Collapse a description to one line and bound its length on a character boundary.
fn truncate_description(description: &str) -> String {
    let collapsed = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= MAX_DESCRIPTION_CHARS {
        return collapsed;
    }
    let mut truncated: String = collapsed.chars().take(MAX_DESCRIPTION_CHARS - 1).collect();
    truncated.push('…');
    truncated
}
