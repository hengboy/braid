//! CLI behavior for `braid hooks events`, `list`, `test` and `log`.

use std::path::{Path, PathBuf};
use std::process::Command;

use braid_core::runtime::hooks::EVENT_CATALOG;

fn run(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_braid"))
        .env("HOME", home)
        .args(args)
        .output()
        .expect("run braid")
}

fn text(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn write_hooks(home: &Path, contents: &str) -> PathBuf {
    let data_dir = home.join(".braid");
    std::fs::create_dir_all(&data_dir).expect("create data dir");
    std::fs::write(data_dir.join("hooks.toml"), contents).expect("write hooks.toml");
    data_dir
}

#[test]
fn hooks_events_lists_the_full_catalog() {
    let home = tempfile::tempdir().expect("temp HOME");
    let output = run(home.path(), &["hooks", "events"]);
    assert!(output.status.success(), "{}", text(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("EVENT"), "{stdout}");
    assert!(stdout.contains("SOURCE"), "{stdout}");
    assert!(stdout.contains("DESCRIPTION"), "{stdout}");
    for entry in EVENT_CATALOG {
        assert!(
            stdout.contains(entry.kind.as_str()),
            "catalog output misses {}: {stdout}",
            entry.kind.as_str()
        );
        assert!(
            stdout.contains(entry.description),
            "catalog output misses description for {}: {stdout}",
            entry.kind.as_str()
        );
    }
    let rows = stdout
        .lines()
        .filter(|line| {
            EVENT_CATALOG
                .iter()
                .any(|entry| line.starts_with(entry.kind.as_str()))
        })
        .count();
    assert_eq!(rows, EVENT_CATALOG.len());
}

#[test]
fn hooks_list_shows_event_patterns_and_conditions() {
    let home = tempfile::tempdir().expect("temp HOME");
    write_hooks(
        home.path(),
        r#"
[[hooks]]
id = "approval-wild"
event = "approval.*"
command = "/usr/bin/true"
when = { status = "pending" }

[[hooks]]
id = "turn-filter"
event = "turn.*"
command = "/usr/bin/true"
filter = { outcome = "completed", provider = "codex" }

[[hooks]]
id = "plain"
event = "thread.started"
command = "/usr/bin/true"
"#,
    );
    let output = run(home.path(), &["hooks", "list"]);
    assert!(output.status.success(), "{}", text(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("WHEN"), "{stdout}");
    assert!(stdout.contains("approval.*"), "{stdout}");
    assert!(stdout.contains("status=pending"), "{stdout}");
    assert!(stdout.contains("turn.*"), "{stdout}");
    assert!(
        stdout.contains("outcome=completed,provider=codex"),
        "{stdout}"
    );
    assert!(stdout.contains("plain"), "{stdout}");
}

#[test]
fn hooks_test_matches_patterns_and_explains_when_skips() {
    let home = tempfile::tempdir().expect("temp HOME");
    write_hooks(
        home.path(),
        r#"
[[hooks]]
id = "approval-wild"
event = "approval.*"
command = "/usr/bin/true"
when = { status = "pending" }

[[hooks]]
id = "approval-approved"
event = "approval.*"
command = "/usr/bin/true"
when = { status = "approved" }

[[hooks]]
id = "turn-filter"
event = "turn.*"
command = "/usr/bin/true"
filter = { outcome = "completed", provider = "codex" }

[[hooks]]
id = "turn-failed"
event = "turn.*"
command = "/usr/bin/true"
when = { outcome = "failed" }

[[hooks]]
id = "workspace-cleaned"
event = "workspace.updated"
command = "/usr/bin/true"
when = { workspace_id = "test-workspace", status = "cleaned" }

[[hooks]]
id = "workspace-other"
event = "workspace.updated"
command = "/usr/bin/true"
when = { workspace_id = "other-workspace" }

[[hooks]]
id = "task-running"
event = "background_task.started"
command = "/usr/bin/true"
when = { status = "running" }

[[hooks]]
id = "task-failed"
event = "background_task.started"
command = "/usr/bin/true"
when = { status = "failed" }
"#,
    );

    let approval = run(home.path(), &["hooks", "test", "approval.waiting"]);
    assert!(approval.status.success(), "{}", text(&approval));
    let stdout = String::from_utf8_lossy(&approval.stdout);
    assert!(
        stdout.contains("\"event\": \"approval.waiting\""),
        "{stdout}"
    );
    assert!(
        stdout.contains("skipping hook `approval-approved`"),
        "{stdout}"
    );
    assert_eq!(
        stdout.matches("running `/usr/bin/true`").count(),
        1,
        "{stdout}"
    );

    let turn = run(home.path(), &["hooks", "test", "turn.ended"]);
    assert!(turn.status.success(), "{}", text(&turn));
    let stdout = String::from_utf8_lossy(&turn.stdout);
    assert!(stdout.contains("skipping hook `turn-failed`"), "{stdout}");
    assert_eq!(
        stdout.matches("running `/usr/bin/true`").count(),
        1,
        "{stdout}"
    );

    let workspace = run(home.path(), &["hooks", "test", "workspace.updated"]);
    assert!(workspace.status.success(), "{}", text(&workspace));
    let stdout = String::from_utf8_lossy(&workspace.stdout);
    assert!(
        stdout.contains("skipping hook `workspace-other`"),
        "{stdout}"
    );
    assert_eq!(
        stdout.matches("running `/usr/bin/true`").count(),
        1,
        "{stdout}"
    );

    let task = run(home.path(), &["hooks", "test", "background_task.started"]);
    assert!(task.status.success(), "{}", text(&task));
    let stdout = String::from_utf8_lossy(&task.stdout);
    assert!(stdout.contains("skipping hook `task-failed`"), "{stdout}");
    assert_eq!(
        stdout.matches("running `/usr/bin/true`").count(),
        1,
        "{stdout}"
    );

    let unknown = run(home.path(), &["hooks", "test", "turn.finish"]);
    assert!(!unknown.status.success());
    assert!(
        text(&unknown).contains("unknown hook event `turn.finish`"),
        "{}",
        text(&unknown)
    );
}

#[test]
fn hooks_log_reads_empty_store_and_filters_by_status() {
    let home = tempfile::tempdir().expect("temp HOME");
    let all = run(home.path(), &["hooks", "log", "--limit", "5"]);
    assert!(all.status.success(), "{}", text(&all));
    assert!(
        String::from_utf8_lossy(&all.stdout).contains("no hook deliveries recorded yet"),
        "{}",
        text(&all)
    );
    let filtered = run(home.path(), &["hooks", "log", "--status", "dead_letter"]);
    assert!(filtered.status.success(), "{}", text(&filtered));
    assert!(
        String::from_utf8_lossy(&filtered.stdout)
            .contains("no hook deliveries recorded with status `dead_letter` yet"),
        "{}",
        text(&filtered)
    );
}
