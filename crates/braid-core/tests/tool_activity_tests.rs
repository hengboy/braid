//! Behavior coverage for enriched tool activity at the stable public boundaries:
//! the protocol wire types, the adapter-to-core event port, and the hot buffer's
//! chronological tool ordering.

use braid_core::blob_store::BlobStore;
use braid_core::ports::NormalizedAgentEvent;
use braid_core::runtime::hot_buffer::{ActiveTurnBuffer, HotBufferLimits};
use braid_protocol::domain::{
    ToolCallCategory, ToolCallMetadata, ToolCallStatus, ToolCompactionMetadata, ToolFileChange,
    ToolSearchMetadata, ToolSkillMetadata, ToolTodoItem, ToolTodoStatus, ToolWebMetadata,
    ToolWebResult,
};
use serde_json::json;

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

fn limits() -> HotBufferLimits {
    HotBufferLimits {
        max_bytes: 4 * MIB,
        tool_blob_threshold: 256 * KIB,
        trailing_window_bytes: 64 * KIB,
        checkpoint_interval_ms: 5_000,
    }
}

fn buffer(dir: &std::path::Path) -> ActiveTurnBuffer {
    ActiveTurnBuffer::new(
        "thread-1",
        "turn-1",
        0,
        BlobStore::new(dir.join("blobs")),
        limits(),
    )
}

#[test]
fn tool_call_category_vocabulary_round_trips_with_unknown_fallback() {
    let cases = [
        ("command", ToolCallCategory::Command),
        ("file_read", ToolCallCategory::FileRead),
        ("file_change", ToolCallCategory::FileChange),
        ("file_search", ToolCallCategory::FileSearch),
        ("web_search", ToolCallCategory::WebSearch),
        ("web_fetch", ToolCallCategory::WebFetch),
        ("todo_list", ToolCallCategory::TodoList),
        ("subagent", ToolCallCategory::Subagent),
        ("context_compaction", ToolCallCategory::ContextCompaction),
        ("skill", ToolCallCategory::Skill),
        ("dynamic", ToolCallCategory::Dynamic),
    ];
    for (wire, expected) in cases {
        let decoded: ToolCallCategory =
            serde_json::from_value(json!(wire)).expect("known category must decode");
        assert_eq!(decoded, expected, "wire value {wire} must be recognized");
        assert_eq!(serde_json::to_value(decoded).unwrap(), json!(wire));
    }
    let future: ToolCallCategory =
        serde_json::from_value(json!("future_tool")).expect("a future category must degrade");
    assert!(matches!(future, ToolCallCategory::Unknown));
}

#[test]
fn typed_tool_metadata_round_trips_all_categories() {
    let metadata = ToolCallMetadata {
        files: vec![ToolFileChange {
            path: "src/app.ts".to_owned(),
            additions: Some(2),
            deletions: Some(1),
            diff: Some("+new\n-old".to_owned()),
            is_new: None,
            edit_count: None,
        }],
        search: Some(ToolSearchMetadata {
            pattern: "needle".to_owned(),
            matches: vec!["src/a.ts".to_owned()],
        }),
        web: Some(ToolWebMetadata {
            query: Some("braid".to_owned()),
            url: None,
            results: vec![ToolWebResult {
                title: "Braid".to_owned(),
                url: "https://example.test".to_owned(),
                snippet: None,
            }],
            content: None,
        }),
        todos: vec![ToolTodoItem {
            text: "one".to_owned(),
            status: ToolTodoStatus::InProgress,
        }],
        compaction: Some(ToolCompactionMetadata {
            before_tokens: Some(120_000),
            after_tokens: Some(24_000),
            failed: false,
            reason: None,
        }),
        skill: Some(ToolSkillMetadata {
            name: "planning".to_owned(),
            arguments: Some("build it".to_owned()),
        }),
    };
    let value = serde_json::to_value(&metadata).expect("metadata must serialize");
    let decoded: ToolCallMetadata =
        serde_json::from_value(value.clone()).expect("metadata must decode");
    assert_eq!(decoded, metadata);
    assert_eq!(value["files"][0]["path"], json!("src/app.ts"));
    assert_eq!(value["search"]["pattern"], json!("needle"));
    assert_eq!(
        value["web"]["results"][0]["url"],
        json!("https://example.test")
    );
    assert_eq!(value["todos"][0]["status"], json!("in_progress"));
    assert_eq!(value["compaction"]["after_tokens"], json!(24_000u64));
    assert_eq!(value["skill"]["name"], json!("planning"));

    let empty: ToolCallMetadata = serde_json::from_value(json!({})).unwrap();
    assert_eq!(empty, ToolCallMetadata::default());
}

#[test]
fn normalized_tool_started_keeps_id_name_and_input() {
    // Deserialization keeps the test stable if an optional provider hint is added later.
    let event: NormalizedAgentEvent = serde_json::from_value(json!({
        "type": "tool_started",
        "tool_call_id": "tc-1",
        "name": "Bash",
        "input": { "command": "cargo test" }
    }))
    .expect("ToolStarted must decode");
    let value = serde_json::to_value(&event).expect("ToolStarted must serialize");
    assert_eq!(value["type"], json!("tool_started"));
    let decoded: NormalizedAgentEvent =
        serde_json::from_value(value).expect("ToolStarted must round-trip");
    match decoded {
        NormalizedAgentEvent::ToolStarted {
            tool_call_id,
            name,
            input,
        } => {
            assert_eq!(tool_call_id, "tc-1");
            assert_eq!(name, "Bash");
            assert_eq!(input["command"], json!("cargo test"));
        }
        other => panic!("expected ToolStarted, got {other:?}"),
    }
}

#[test]
fn late_tool_input_reclassifies_a_running_row_without_resetting_it() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut buf = buffer(dir.path());
    buf.tool_started_with_input("tc-1", "shell", &json!({}), 1_000);

    let progress = buf
        .tool_input("tc-1", &json!({ "command": "ls -la" }))
        .expect("a known running tool accepts late input");

    assert_eq!(progress.status, ToolCallStatus::Running);
    assert_eq!(progress.started_at, Some(1_000));
    assert_eq!(progress.title.as_deref(), Some("ls -la"));
    assert_eq!(progress.input.as_deref(), Some("ls -la"));
    assert!(
        buf.tool_input("missing", &json!({ "command": "x" }))
            .is_none(),
        "an unknown tool call is left untouched"
    );
    assert!(
        buf.tool_input("tc-1", &serde_json::Value::Null).is_none(),
        "a null input is not a late argument update"
    );
}

#[test]
fn normalized_tool_completed_carries_exit_code_and_metadata() {
    let event = NormalizedAgentEvent::ToolCompleted {
        tool_call_id: "tc-1".to_owned(),
        status: ToolCallStatus::Completed,
        output_preview: Some("ok".to_owned()),
        exit_code: Some(1),
        metadata: Some(ToolCallMetadata {
            files: vec![ToolFileChange {
                path: "src/lib.rs".to_owned(),
                additions: None,
                deletions: None,
                diff: None,
                is_new: None,
                edit_count: None,
            }],
            ..Default::default()
        }),
    };
    let value = serde_json::to_value(&event).expect("ToolCompleted must serialize");
    assert_eq!(value["exit_code"], json!(1));
    assert_eq!(value["metadata"]["files"][0]["path"], json!("src/lib.rs"));
    let decoded: NormalizedAgentEvent =
        serde_json::from_value(value).expect("ToolCompleted must round-trip");
    match decoded {
        NormalizedAgentEvent::ToolCompleted {
            exit_code,
            metadata,
            ..
        } => {
            assert_eq!(exit_code, Some(1));
            assert_eq!(metadata.expect("metadata").files[0].path, "src/lib.rs");
        }
        other => panic!("expected ToolCompleted, got {other:?}"),
    }
}

#[test]
fn legacy_tool_completed_without_new_fields_still_decodes() {
    let raw = r#"{
        "type": "tool_completed",
        "tool_call_id": "tc-old",
        "status": "completed",
        "output_preview": "done"
    }"#;
    let event: NormalizedAgentEvent =
        serde_json::from_str(raw).expect("a legacy ToolCompleted must decode");
    match event {
        NormalizedAgentEvent::ToolCompleted {
            tool_call_id,
            exit_code,
            metadata,
            ..
        } => {
            assert_eq!(tool_call_id, "tc-old");
            assert_eq!(exit_code, None);
            assert_eq!(metadata, None);
        }
        other => panic!("expected ToolCompleted, got {other:?}"),
    }
}

#[tokio::test]
async fn hot_buffer_returns_tools_in_start_order_not_identifier_order() {
    // AC-004: lexicographic id order (a, z) must not replace chronological start order (z, a).
    let dir = tempfile::tempdir().expect("temp dir");
    let mut buf = buffer(dir.path());

    buf.tool_started("tool-z", "Read");
    buf.tool_started("tool-a", "Bash");
    buf.tool_completed("tool-z", ToolCallStatus::Completed);
    buf.tool_completed("tool-a", ToolCallStatus::Failed);

    let calls = buf.tool_calls();
    let ids: Vec<&str> = calls
        .iter()
        .map(|call| call.tool_call_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["tool-z", "tool-a"],
        "tool history must follow start order, not BTreeMap identifier order"
    );

    let snapshot = buf.snapshot();
    let snapshot_ids: Vec<&str> = snapshot
        .active_tools
        .iter()
        .map(|call| call.tool_call_id.as_str())
        .collect();
    assert_eq!(
        snapshot_ids, ids,
        "a reconnecting client must see the same order"
    );
}

#[test]
fn shared_classifier_maps_provider_neutral_names_to_categories() {
    use braid_core::runtime::tool_activity::{ClassifiedTool, classify};

    let cases: Vec<(&str, serde_json::Value, ToolCallCategory)> = vec![
        (
            "bash",
            json!({ "command": "cargo test" }),
            ToolCallCategory::Command,
        ),
        (
            "write",
            json!({ "filePath": "src/a.rs" }),
            ToolCallCategory::FileChange,
        ),
        (
            "Edit",
            json!({ "path": "src/b.rs" }),
            ToolCallCategory::FileChange,
        ),
        (
            "apply_patch",
            json!({ "patch": "*** Begin Patch" }),
            ToolCallCategory::FileChange,
        ),
        (
            "read",
            json!({ "path": "src/c.rs" }),
            ToolCallCategory::FileRead,
        ),
        (
            "Read",
            json!({ "filePath": "src/d.rs" }),
            ToolCallCategory::FileRead,
        ),
        (
            "read_file",
            json!({ "path": "src/e.rs" }),
            ToolCallCategory::FileRead,
        ),
        (
            "grep",
            json!({ "pattern": "needle" }),
            ToolCallCategory::FileSearch,
        ),
        (
            "Glob",
            json!({ "pattern": "**/*.rs" }),
            ToolCallCategory::FileSearch,
        ),
        (
            "websearch",
            json!({ "query": "braid" }),
            ToolCallCategory::WebSearch,
        ),
        (
            "WebSearch",
            json!({ "query": "braid" }),
            ToolCallCategory::WebSearch,
        ),
        (
            "webfetch",
            json!({ "url": "https://example.test" }),
            ToolCallCategory::WebFetch,
        ),
        (
            "WebFetch",
            json!({ "url": "https://example.test" }),
            ToolCallCategory::WebFetch,
        ),
        (
            "todowrite",
            json!({ "todos": [] }),
            ToolCallCategory::TodoList,
        ),
        (
            "TodoWrite",
            json!({ "todos": [] }),
            ToolCallCategory::TodoList,
        ),
        (
            "task",
            json!({ "prompt": "inspect" }),
            ToolCallCategory::Subagent,
        ),
        (
            "Task",
            json!({ "prompt": "inspect" }),
            ToolCallCategory::Subagent,
        ),
        (
            "Skill",
            json!({ "skill": "planning" }),
            ToolCallCategory::Skill,
        ),
        (
            "skill",
            json!({ "skill": "planning" }),
            ToolCallCategory::Skill,
        ),
        (
            "future_tool_xyz",
            json!({ "anything": true }),
            ToolCallCategory::Unknown,
        ),
    ];

    for (name, input, expected) in cases {
        let classified: ClassifiedTool = classify(name, &input);
        assert_eq!(
            classified.category, expected,
            "category mismatch for {name} with {input}"
        );
    }

    let cmd = classify("bash", &json!({ "command": "cargo test" }));
    assert!(
        cmd.title.as_deref().unwrap_or("").contains("cargo test"),
        "command title should be derived: {:?}",
        cmd.title
    );

    let edit = classify("write", &json!({ "filePath": "src/a.rs" }));
    assert!(
        edit.title.as_deref().unwrap_or("").contains("src/a.rs"),
        "file-change title should be derived: {:?}",
        edit.title
    );

    let dynamic = classify(
        "future_tool_xyz",
        &json!({ "description": "Resolve a library id" }),
    );
    assert_eq!(
        dynamic.title.as_deref(),
        Some("Resolve a library id"),
        "an unclassified tool may use the provider's own description"
    );
    let undescribed = classify("future_tool_xyz", &json!({ "anything": true }));
    assert!(
        undescribed.title.is_none(),
        "an unclassified tool without a description gets no guessed title"
    );
}

// REQ-003 / AC-002 counterexample: metadata derived from provider fields is persisted evidence, so
// one huge diff, fetched page or search match must be bounded with a visible truncation marker
// instead of storing the provider's whole value in the turn row.
#[test]
fn tool_metadata_bounds_large_provider_values_and_keeps_small_fields() {
    use braid_core::runtime::tool_activity::classify;

    let huge = "x".repeat(120 * KIB);

    let file_change = classify("write", &json!({ "path": "src/app.ts", "diff": huge }));
    let files = &file_change
        .metadata
        .as_ref()
        .expect("file-change metadata")
        .files;
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "src/app.ts", "the small path must survive");
    let diff = files[0].diff.as_deref().expect("bounded diff");
    assert!(
        diff.len() < huge.len(),
        "a file diff must not persist the provider's whole value: {} bytes",
        diff.len()
    );
    assert!(
        diff.ends_with('…'),
        "a truncated metadata value carries a visible marker: {:?}",
        &diff[diff.len().saturating_sub(8)..]
    );

    let web_fetch = classify(
        "webfetch",
        &json!({ "url": "https://example.test/doc", "content": huge }),
    );
    let web = web_fetch
        .metadata
        .as_ref()
        .expect("web-fetch metadata")
        .web
        .as_ref()
        .expect("web metadata");
    assert_eq!(
        web.url.as_deref(),
        Some("https://example.test/doc"),
        "the small URL must survive"
    );
    let content = web.content.as_deref().expect("bounded content");
    assert!(
        content.len() < huge.len(),
        "fetched content must not persist the provider's whole value: {} bytes",
        content.len()
    );
    assert!(
        content.ends_with('…'),
        "a truncated fetched page carries a visible marker"
    );

    let file_search = classify("grep", &json!({ "pattern": "needle", "matches": [huge] }));
    let search = file_search
        .metadata
        .as_ref()
        .expect("file-search metadata")
        .search
        .as_ref()
        .expect("search metadata");
    assert_eq!(search.pattern, "needle", "the small pattern must survive");
    assert_eq!(search.matches.len(), 1);
    let matched = &search.matches[0];
    assert!(
        matched.len() < huge.len(),
        "a search match must not persist the provider's whole value: {} bytes",
        matched.len()
    );
    assert!(
        matched.ends_with('…'),
        "a truncated search match carries a visible marker"
    );

    let persisted =
        serde_json::to_value(file_change.metadata.clone().expect("file-change metadata"))
            .expect("metadata serializes");
    assert!(
        persisted.to_string().len() < 64 * KIB,
        "persisted metadata must stay bounded: {} bytes",
        persisted.to_string().len()
    );
}

// REQ-003 / AC-002: the row title is bounded to 120 bytes at a UTF-8 boundary including the
// ellipsis marker.
#[test]
fn tool_title_stays_within_the_documented_byte_bound() {
    use braid_core::runtime::tool_activity::classify;

    let ascii = "a".repeat(300);
    let classified = classify("bash", &json!({ "command": ascii }));
    let title = classified.title.expect("command title");
    assert!(
        title.len() <= 120,
        "a title must stay within 120 bytes including the marker: {} bytes",
        title.len()
    );
    assert!(title.ends_with('…'), "a truncated title carries a marker");

    let wide = "界".repeat(200);
    let classified = classify("bash", &json!({ "command": wide }));
    let title = classified.title.expect("command title");
    assert!(
        title.len() <= 120,
        "a multibyte title must stay within 120 bytes including the marker: {} bytes",
        title.len()
    );
    assert!(
        title
            .chars()
            .all(|character| character == '界' || character == '…'),
        "a bounded title never splits a multibyte character: {title:?}"
    );
}

// REQ-005 / REQ-006 / AC-008: a file-read tool must expose the path as typed metadata so the
// client can request the confined workspace preview.
#[test]
fn file_read_tools_expose_the_path_metadata() {
    use braid_core::runtime::tool_activity::classify;

    let cases = [
        ("read", json!({ "file_path": "src/app.ts" })),
        ("Read", json!({ "path": "src/app.ts" })),
        ("read_file", json!({ "path": "src/app.ts" })),
    ];
    for (name, input) in cases {
        let classified = classify(name, &input);
        assert_eq!(
            classified.category,
            ToolCallCategory::FileRead,
            "{name} must classify as a file read"
        );
        let files = &classified
            .metadata
            .as_ref()
            .unwrap_or_else(|| panic!("{name} must expose file metadata"))
            .files;
        assert_eq!(files.len(), 1, "{name} must expose one file path");
        assert_eq!(
            files[0].path, "src/app.ts",
            "{name} must keep the workspace-relative path for previewing"
        );
    }
}

#[test]
fn planning_tools_normalize_todos_steps_plans_and_status_aliases() {
    use braid_core::runtime::tool_activity::classify;

    let claude = classify(
        "TodoWrite",
        &json!({ "todos": [
            { "content": "Inspect", "status": "completed" },
            { "content": "Implement", "status": "in_progress" },
            { "content": "Verify", "status": "pending" },
        ] }),
    );
    assert_eq!(claude.category, ToolCallCategory::TodoList);
    assert_eq!(claude.title.as_deref(), Some("Update todos"));
    assert_eq!(
        claude.metadata.expect("claude todos").todos,
        vec![
            ToolTodoItem {
                text: "Inspect".into(),
                status: ToolTodoStatus::Completed
            },
            ToolTodoItem {
                text: "Implement".into(),
                status: ToolTodoStatus::InProgress
            },
            ToolTodoItem {
                text: "Verify".into(),
                status: ToolTodoStatus::Pending
            },
        ]
    );

    let opencode = classify(
        "todowrite",
        &json!({ "todos": [ { "text": "Ship", "status": "finished" } ] }),
    );
    assert_eq!(opencode.category, ToolCallCategory::TodoList);
    assert_eq!(
        opencode.metadata.expect("opencode todos").todos[0],
        ToolTodoItem {
            text: "Ship".into(),
            status: ToolTodoStatus::Completed
        }
    );

    let codex = classify(
        "update_plan",
        &json!({ "plan": [
            { "step": "Read code", "status": "completed" },
            { "step": "Write patch", "status": "inProgress" },
            { "step": "Run tests", "status": "pending" },
        ] }),
    );
    assert_eq!(codex.category, ToolCallCategory::TodoList);
    assert_eq!(
        codex.metadata.expect("plan todos").todos,
        vec![
            ToolTodoItem {
                text: "Read code".into(),
                status: ToolTodoStatus::Completed
            },
            ToolTodoItem {
                text: "Write patch".into(),
                status: ToolTodoStatus::InProgress
            },
            ToolTodoItem {
                text: "Run tests".into(),
                status: ToolTodoStatus::Pending
            },
        ]
    );

    let steps = classify(
        "update_steps",
        &json!({ "steps": [
            { "title": "Design", "status": "done" },
            { "title": "Build", "status": "in-progress" },
            { "title": "Review", "status": "todo" },
        ] }),
    );
    assert_eq!(steps.category, ToolCallCategory::TodoList);
    assert_eq!(
        steps.metadata.expect("steps todos").todos,
        vec![
            ToolTodoItem {
                text: "Design".into(),
                status: ToolTodoStatus::Completed
            },
            ToolTodoItem {
                text: "Build".into(),
                status: ToolTodoStatus::InProgress
            },
            ToolTodoItem {
                text: "Review".into(),
                status: ToolTodoStatus::Pending
            },
        ]
    );

    let generic = classify(
        "todo",
        &json!({ "items": [ { "description": "One", "status": "running" }, { "description": "Two" } ] }),
    );
    assert_eq!(generic.category, ToolCallCategory::TodoList);
    assert_eq!(
        generic.metadata.expect("generic todos").todos,
        vec![
            ToolTodoItem {
                text: "One".into(),
                status: ToolTodoStatus::InProgress
            },
            ToolTodoItem {
                text: "Two".into(),
                status: ToolTodoStatus::Pending
            },
        ]
    );
}
