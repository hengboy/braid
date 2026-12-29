//! Behavior coverage for read-only agent skill and command discovery.
//!
//! Every case builds a temporary home and project and drives the public
//! `braid_adapters::extensions` entry point, so the documented directory map, frontmatter
//! parsing, precedence and confinement are all observed without a live agent CLI.

use std::fs;
use std::path::Path;

use braid_adapters::extensions::list_agent_extensions;
use braid_protocol::http::{AgentExtensionKind, AgentExtensionSource};
use tempfile::TempDir;

fn write(root: &Path, relative: &str, body: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::write(path, body).expect("write fixture");
}

fn skill(name: &str, description: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n\nBody.\n")
}

fn command(description: &str) -> String {
    format!("---\ndescription: {description}\n---\n\nRun it.\n")
}

#[test]
fn claude_lists_user_and_project_skills_and_commands() {
    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");
    write(
        home.path(),
        ".claude/skills/bro/SKILL.md",
        &skill("bro", "Restate the last message."),
    );
    write(
        home.path(),
        ".claude/commands/review.md",
        &command("Review the diff."),
    );
    write(
        project.path(),
        ".claude/skills/proj-only/SKILL.md",
        &skill("proj-only", "Project skill."),
    );
    write(
        project.path(),
        ".claude/commands/team/deploy.md",
        &command("Deploy the app."),
    );

    let list = list_agent_extensions("claude", Some(project.path()), Some(home.path()));

    assert!(list.supported);
    let names: Vec<&str> = list
        .extensions
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, vec!["bro", "proj-only", "review", "team:deploy"]);
    let bro = &list.extensions[0];
    assert_eq!(bro.kind, AgentExtensionKind::Skill);
    assert_eq!(bro.source, AgentExtensionSource::User);
    assert_eq!(bro.invocation, "/bro");
    assert_eq!(bro.description, "Restate the last message.");
    let deploy = list
        .extensions
        .iter()
        .find(|entry| entry.name == "team:deploy")
        .expect("nested command");
    assert_eq!(deploy.kind, AgentExtensionKind::Command);
    assert_eq!(deploy.source, AgentExtensionSource::Project);
    assert_eq!(deploy.invocation, "/team:deploy");
    assert_eq!(deploy.description, "Deploy the app.");
}

#[test]
fn claude_sdk_lists_the_same_skills_commands_and_invocation_as_claude() {
    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");
    write(
        home.path(),
        ".claude/skills/bro/SKILL.md",
        &skill("bro", "Restate the last message."),
    );
    write(
        home.path(),
        ".claude/commands/review.md",
        &command("Review the diff."),
    );
    write(
        project.path(),
        ".claude/skills/overlap/SKILL.md",
        &skill("overlap", "Project skill."),
    );
    write(
        home.path(),
        ".claude/commands/overlap.md",
        &command("User command."),
    );
    write(
        project.path(),
        ".claude/commands/team/deploy.md",
        &command("Deploy the app."),
    );

    let claude = list_agent_extensions("claude", Some(project.path()), Some(home.path()));
    let sdk = list_agent_extensions("claude_sdk", Some(project.path()), Some(home.path()));

    assert!(sdk.supported);
    assert_eq!(sdk, claude);
    let names: Vec<&str> = sdk
        .extensions
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, vec!["bro", "overlap", "review", "team:deploy"]);
    let overlap = sdk
        .extensions
        .iter()
        .find(|entry| entry.name == "overlap")
        .expect("overlap entry");
    assert_eq!(overlap.kind, AgentExtensionKind::Skill);
    assert_eq!(overlap.invocation, "/overlap");
    let deploy = sdk
        .extensions
        .iter()
        .find(|entry| entry.name == "team:deploy")
        .expect("nested command");
    assert_eq!(deploy.kind, AgentExtensionKind::Command);
    assert_eq!(deploy.invocation, "/team:deploy");
}

#[test]
fn claude_does_not_read_the_shared_agents_directory() {
    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");
    write(
        home.path(),
        ".agents/skills/shared/SKILL.md",
        &skill("shared", "Shared skill."),
    );

    let list = list_agent_extensions("claude", Some(project.path()), Some(home.path()));

    assert!(list.supported);
    assert!(list.extensions.is_empty());
}

#[test]
fn claude_prefers_a_user_skill_over_the_project_copy() {
    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");
    write(
        home.path(),
        ".claude/skills/deploy/SKILL.md",
        &skill("deploy", "User copy."),
    );
    write(
        project.path(),
        ".claude/skills/deploy/SKILL.md",
        &skill("deploy", "Project copy."),
    );

    let list = list_agent_extensions("claude", Some(project.path()), Some(home.path()));

    assert_eq!(list.extensions.len(), 1);
    assert_eq!(list.extensions[0].source, AgentExtensionSource::User);
    assert_eq!(list.extensions[0].description, "User copy.");
}

#[test]
fn codex_uses_agents_skills_and_ignores_legacy_prompts() {
    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");
    write(
        home.path(),
        ".agents/skills/bro/SKILL.md",
        &skill("bro", "Restate the last message."),
    );
    write(
        project.path(),
        ".agents/skills/repo/SKILL.md",
        &skill("repo", "Repo skill."),
    );
    write(
        home.path(),
        ".codex/prompts/draftpr.md",
        &command("Draft a pull request."),
    );
    write(
        home.path(),
        ".claude/skills/claude-only/SKILL.md",
        &skill("claude-only", "Not Codex."),
    );

    let list = list_agent_extensions("codex", Some(project.path()), Some(home.path()));

    assert!(list.supported);
    let names: Vec<&str> = list
        .extensions
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, vec!["bro", "repo"]);
    assert_eq!(list.extensions[0].invocation, "$bro");
    assert_eq!(list.extensions[1].invocation, "$repo");
    assert!(
        !list.extensions.iter().any(|entry| entry.name == "draftpr"),
        "legacy .codex/prompts commands must not be discovered"
    );
}

#[test]
fn opencode_lists_all_documented_sources_with_project_precedence() {
    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");
    write(
        home.path(),
        ".claude/skills/from-claude/SKILL.md",
        &skill("from-claude", "Claude source."),
    );
    write(
        home.path(),
        ".agents/skills/shared/SKILL.md",
        &skill("shared", "User copy."),
    );
    write(
        home.path(),
        ".config/opencode/skills/native/SKILL.md",
        &skill("native", "Native source."),
    );
    write(
        project.path(),
        ".opencode/skills/shared/SKILL.md",
        &skill("shared", "Project copy."),
    );
    write(
        project.path(),
        ".opencode/skills/group/release/SKILL.md",
        &skill("release", "Release skill."),
    );
    write(
        project.path(),
        ".opencode/skills/quick.md",
        &skill("quick", "Flat skill."),
    );
    write(
        project.path(),
        ".opencode/commands/team/review.md",
        &command("Team review."),
    );
    write(
        project.path(),
        ".opencode/command/legacy.md",
        &command("Legacy command."),
    );
    write(
        project.path(),
        ".opencode/command/dup.md",
        &command("Legacy duplicate."),
    );
    write(
        project.path(),
        ".opencode/commands/dup.md",
        &command("Current duplicate."),
    );
    write(
        project.path(),
        ".opencode/skills/od-id/SKILL.md",
        &skill("Open Display", "Id from the path."),
    );

    let list = list_agent_extensions("opencode", Some(project.path()), Some(home.path()));

    assert!(list.supported);
    let shared = list
        .extensions
        .iter()
        .find(|entry| entry.name == "shared")
        .expect("shared skill");
    assert_eq!(shared.source, AgentExtensionSource::Project);
    assert_eq!(shared.description, "Project copy.");
    assert_eq!(shared.invocation, "@shared");
    for expected in [
        "@from-claude",
        "@native",
        "@release",
        "@quick",
        "@od-id",
        "/team/review",
        "/legacy",
        "/dup",
    ] {
        assert!(
            list.extensions
                .iter()
                .any(|entry| entry.invocation == expected),
            "missing {expected}"
        );
    }
    let legacy = list
        .extensions
        .iter()
        .find(|entry| entry.invocation == "/legacy")
        .expect("legacy command");
    assert_eq!(legacy.kind, AgentExtensionKind::Command);
    let duplicate = list
        .extensions
        .iter()
        .find(|entry| entry.invocation == "/dup")
        .expect("duplicate command");
    assert_eq!(duplicate.description, "Current duplicate.");
}

#[test]
fn unknown_provider_reports_unsupported() {
    let home = TempDir::new().expect("home");
    let list = list_agent_extensions("acp:custom", None, Some(home.path()));
    assert!(!list.supported);
    assert!(list.extensions.is_empty());
}

#[cfg(unix)]
#[test]
fn project_command_symlink_outside_its_source_is_ignored() {
    use std::os::unix::fs::symlink;

    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");
    let outside = TempDir::new().expect("outside");
    write(
        outside.path(),
        "secret.md",
        &command("SECRET_DESCRIPTION_DO_NOT_LEAK"),
    );
    let commands = project.path().join(".claude/commands");
    fs::create_dir_all(&commands).expect("commands directory");
    symlink(outside.path().join("secret.md"), commands.join("leak.md")).expect("symlink");

    let list = list_agent_extensions("claude", Some(project.path()), Some(home.path()));

    assert!(list.supported);
    assert!(list.extensions.is_empty());
}

#[test]
fn descriptions_fall_back_to_the_first_body_line() {
    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");
    write(
        home.path(),
        ".claude/skills/plain/SKILL.md",
        "# Plain skill\n\nMore text.\n",
    );

    let list = list_agent_extensions("claude", Some(project.path()), Some(home.path()));

    assert_eq!(list.extensions[0].description, "Plain skill");
}

#[test]
fn frontmatter_flags_never_hide_a_skill() {
    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");
    write(
        home.path(),
        ".claude/skills/bro/SKILL.md",
        "---\nname: bro\ndescription: Restate the last message.\ndisable-model-invocation: true\n---\n\nBody.\n",
    );
    write(
        project.path(),
        ".opencode/skills/quick.md",
        "---\nname: quick\ndescription: Flat skill.\ndisable-model-invocation: true\n---\n\nBody.\n",
    );

    let claude = list_agent_extensions("claude", Some(project.path()), Some(home.path()));
    let bro = claude
        .extensions
        .iter()
        .find(|entry| entry.name == "bro")
        .expect("user skill that disables model invocation");
    assert_eq!(bro.kind, AgentExtensionKind::Skill);
    assert_eq!(bro.invocation, "/bro");

    let opencode = list_agent_extensions("opencode", Some(project.path()), Some(home.path()));
    let quick = opencode
        .extensions
        .iter()
        .find(|entry| entry.name == "quick")
        .expect("flat skill that disables model invocation");
    assert_eq!(quick.kind, AgentExtensionKind::Skill);
    assert_eq!(quick.invocation, "@quick");
}

#[test]
fn claude_prefers_a_skill_over_a_same_named_command_file() {
    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");
    write(
        home.path(),
        ".claude/commands/overlap.md",
        &command("User command."),
    );
    write(
        project.path(),
        ".claude/skills/overlap/SKILL.md",
        &skill("overlap", "Project skill."),
    );

    let list = list_agent_extensions("claude", Some(project.path()), Some(home.path()));

    let matching: Vec<_> = list
        .extensions
        .iter()
        .filter(|entry| entry.name == "overlap")
        .collect();
    assert_eq!(matching.len(), 1);
    assert_eq!(matching[0].kind, AgentExtensionKind::Skill);
    assert_eq!(matching[0].source, AgentExtensionSource::Project);
}

#[test]
fn antigravity_lists_gemini_and_agents_skills_with_project_precedence() {
    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");
    write(
        home.path(),
        ".gemini/config/skills/global-only/SKILL.md",
        &skill("global-only", "User global skill."),
    );
    write(
        home.path(),
        ".gemini/config/skills/shared/SKILL.md",
        &skill("shared", "User copy."),
    );
    write(
        project.path(),
        ".agents/skills/shared/SKILL.md",
        &skill("shared", "Project copy."),
    );
    write(
        project.path(),
        ".agent/skills/legacy-agent/SKILL.md",
        &skill("legacy-agent", "Legacy project skill."),
    );

    let list = list_agent_extensions("antigravity", Some(project.path()), Some(home.path()));

    assert!(list.supported);
    let names: Vec<&str> = list
        .extensions
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, vec!["global-only", "legacy-agent", "shared"]);
    let shared = list
        .extensions
        .iter()
        .find(|entry| entry.name == "shared")
        .expect("shared skill");
    assert_eq!(shared.source, AgentExtensionSource::Project);
    assert_eq!(shared.description, "Project copy.");
    assert_eq!(shared.invocation, "/shared");
}
