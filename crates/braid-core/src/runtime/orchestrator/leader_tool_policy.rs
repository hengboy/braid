//! Pure host approval policy for an Orchestrator main session running under FullAccess.
//!
//! The Orchestrator main turn keeps its `Supervised` clamp so every provider reports an
//! `ApprovalRequested` before touching files or commands. This policy then decides whether one
//! leader `ToolApproval` request is safe for the host to answer automatically: orchestration MCP
//! tools, todo/plan tools and read-only file/search tools are allowed without a human card, while
//! file changes, commands, browser interactions and unknown tools are denied fail-closed.

use braid_protocol::domain::{ApprovalRequest, ToolCallCategory};
use serde_json::Value;

use crate::runtime::tool_activity;

/// Host decision for one Orchestrator leader `ToolApproval` request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OrchestratorLeaderToolDecision {
    AutoApprove,
    AutoDeny,
}

/// Decide one Orchestrator leader tool approval request without human interaction.
pub(super) fn evaluate_orchestrator_leader_tool_approval(
    request: &ApprovalRequest,
) -> OrchestratorLeaderToolDecision {
    let names = tool_name_candidates(request);
    let normalized: Vec<String> = names
        .iter()
        .map(|name| normalize_tool_name(name))
        .filter(|name| !name.is_empty())
        .collect();
    let has_wrapped_mcp_call = normalized.iter().any(|name| is_wrapped_mcp_call_tool(name));
    let has_command = request
        .command
        .as_deref()
        .is_some_and(|command| !command.trim().is_empty())
        || payload_has_command(&request.payload, 0);
    if has_wrapped_mcp_call && has_command {
        return OrchestratorLeaderToolDecision::AutoDeny;
    }
    if normalized
        .iter()
        .any(|name| is_agent_team_orchestration_tool(name))
    {
        return OrchestratorLeaderToolDecision::AutoApprove;
    }
    if has_command {
        return OrchestratorLeaderToolDecision::AutoDeny;
    }
    let categories: Vec<ToolCallCategory> = names
        .iter()
        .map(|name| tool_activity::classify(name, &request.payload).category)
        .collect();
    if categories.iter().any(|category| {
        matches!(
            category,
            ToolCallCategory::FileChange | ToolCallCategory::Command | ToolCallCategory::Subagent
        )
    }) {
        return OrchestratorLeaderToolDecision::AutoDeny;
    }
    if categories.contains(&ToolCallCategory::TodoList)
        || normalized.iter().any(|name| is_todo_tool_name(name))
    {
        return OrchestratorLeaderToolDecision::AutoApprove;
    }
    let is_read_or_search = categories.iter().any(|category| {
        matches!(
            category,
            ToolCallCategory::FileRead | ToolCallCategory::FileSearch
        )
    });
    if is_read_or_search && !normalized.iter().any(|name| is_mutating_tool_name(name)) {
        return OrchestratorLeaderToolDecision::AutoApprove;
    }
    OrchestratorLeaderToolDecision::AutoDeny
}

fn normalize_tool_name(name: &str) -> String {
    name.chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

fn tool_name_candidates(request: &ApprovalRequest) -> Vec<String> {
    let mut names = Vec::new();
    if let Some(name) = request.tool_name.as_deref() {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            names.push(trimmed.to_owned());
        }
    }
    extract_payload_tool_names(&request.payload, &mut names);
    if names
        .iter()
        .map(|name| normalize_tool_name(name))
        .any(|name| is_wrapped_mcp_call_tool(&name))
    {
        extract_wrapped_mcp_tool_names(&request.payload, &mut names);
    }
    names
}

fn is_wrapped_mcp_call_tool(normalized: &str) -> bool {
    normalized == "callmcptool"
}

fn extract_wrapped_mcp_tool_names(value: &Value, out: &mut Vec<String>) {
    const PATHS: &[&str] = &[
        "/toolCall/rawInput/ToolName",
        "/toolCall/rawInput/toolName",
        "/toolCall/rawInput/tool_name",
        "/toolCall/args/ToolName",
        "/toolCall/args/toolName",
        "/toolCall/args/tool_name",
        "/ToolName",
        "/toolName",
        "/tool_name",
    ];
    for pointer in PATHS {
        if let Some(Value::String(name)) = value.pointer(pointer) {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_owned());
            }
        }
    }
}

fn extract_payload_tool_names(value: &Value, out: &mut Vec<String>) {
    let Some(object) = value.as_object() else {
        return;
    };
    for key in ["action", "tool", "tool_name", "toolName"] {
        if let Some(Value::String(name)) = object.get(key) {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_owned());
            }
        }
    }
    for container in ["toolCall", "tool_call", "toolcall", "function", "call"] {
        if let Some(nested) = object.get(container).and_then(Value::as_object) {
            for key in ["name", "toolName", "tool_name"] {
                if let Some(Value::String(name)) = nested.get(key) {
                    let trimmed = name.trim();
                    if !trimmed.is_empty() {
                        out.push(trimmed.to_owned());
                    }
                }
            }
        }
    }
}

fn is_agent_team_orchestration_tool(normalized: &str) -> bool {
    normalized.starts_with("agentteam")
        || normalized.starts_with("braidbrowseragentteam")
        || normalized.starts_with("mcpbraidbrowseragentteam")
}

fn is_todo_tool_name(normalized: &str) -> bool {
    matches!(
        normalized,
        "todowrite"
            | "todoread"
            | "todolist"
            | "todos"
            | "todo"
            | "updatesteps"
            | "updateplan"
            | "updatetodos"
            | "writetodos"
            | "settodos"
    )
}

fn is_mutating_tool_name(normalized: &str) -> bool {
    [
        "write", "edit", "delete", "remove", "patch", "create", "rename", "move", "mkdir", "chmod",
        "shell", "exec", "bash", "command", "apply", "replace", "notebook", "navigate", "script",
    ]
    .iter()
    .any(|token| normalized.contains(token))
}

fn payload_has_command(value: &Value, depth: u8) -> bool {
    if depth > 6 {
        return false;
    }
    match value {
        Value::Object(object) => {
            for key in ["command", "CommandLine", "cmd", "script"] {
                if object.get(key).is_some_and(non_empty_command_value) {
                    return true;
                }
            }
            object
                .values()
                .any(|nested| payload_has_command(nested, depth + 1))
        }
        Value::Array(items) => items
            .iter()
            .any(|item| payload_has_command(item, depth + 1)),
        _ => false,
    }
}

fn non_empty_command_value(value: &Value) -> bool {
    match value {
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(items) => items
            .iter()
            .any(|item| item.as_str().is_some_and(|text| !text.trim().is_empty())),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(tool_name: Option<&str>, command: Option<&str>, payload: Value) -> ApprovalRequest {
        ApprovalRequest {
            tool_name: tool_name.map(str::to_owned),
            command: command.map(str::to_owned),
            payload,
        }
    }

    #[test]
    fn table_of_provider_tool_forms_maps_to_expected_decisions() {
        let cases = vec![
            (
                "opencode agent_team list_agents",
                request(
                    Some("braid-browser_agent_team_list_agents"),
                    None,
                    serde_json::json!({"action": "braid-browser_agent_team_list_agents"}),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "opencode agent_team submit plan",
                request(
                    Some("braid-browser_agent_team_workflow_submit_plan"),
                    None,
                    serde_json::json!({"action": "braid-browser_agent_team_workflow_submit_plan"}),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "claude mcp agent_team spawn",
                request(
                    Some("mcp__braid-browser__agent_team_spawn"),
                    None,
                    serde_json::json!({"tool_name": "mcp__braid-browser__agent_team_spawn"}),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "codex agent_team wait",
                request(Some("agent_team_wait"), None, serde_json::json!({})),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "acp payload toolCall agent_team spawn",
                request(
                    None,
                    None,
                    serde_json::json!({"toolCall": {"name": "agent_team_spawn"}}),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "claude-style payload tool agent_team spawn",
                request(
                    None,
                    None,
                    serde_json::json!({"tool": "mcp__braid-browser__agent_team_spawn"}),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "opencode todo write",
                request(
                    Some("todowrite"),
                    None,
                    serde_json::json!({"action": "todowrite", "todos": []}),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "claude TodoWrite",
                request(
                    Some("TodoWrite"),
                    None,
                    serde_json::json!({"tool_name": "TodoWrite", "todos": []}),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "todo read",
                request(
                    Some("todoread"),
                    None,
                    serde_json::json!({"action": "todoread"}),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "update_plan",
                request(Some("update_plan"), None, serde_json::json!({"plan": []})),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "opencode read",
                request(
                    Some("read"),
                    None,
                    serde_json::json!({"action": "read", "filePath": "src/lib.rs"}),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "claude Read",
                request(
                    Some("Read"),
                    None,
                    serde_json::json!({"tool_name": "Read", "input": {"file_path": "src/lib.rs"}}),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "glob",
                request(
                    Some("glob"),
                    None,
                    serde_json::json!({"action": "glob", "pattern": "**/*.rs"}),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "grep",
                request(
                    Some("grep"),
                    None,
                    serde_json::json!({"action": "grep", "pattern": "fn main"}),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "opencode edit",
                request(
                    Some("edit"),
                    None,
                    serde_json::json!({"action": "edit", "filePath": "src/lib.rs"}),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "write",
                request(
                    Some("write"),
                    None,
                    serde_json::json!({"action": "write", "filePath": "src/lib.rs"}),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "apply_patch",
                request(
                    Some("apply_patch"),
                    None,
                    serde_json::json!({"patch": "*** Begin Patch"}),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "multiedit",
                request(
                    Some("multiedit"),
                    None,
                    serde_json::json!({"file_path": "src/lib.rs"}),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "notebook_edit",
                request(
                    Some("notebook_edit"),
                    None,
                    serde_json::json!({"notebook_path": "a.ipynb"}),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "bash",
                request(
                    Some("bash"),
                    Some("cargo test"),
                    serde_json::json!({"command": "cargo test"}),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "exec_command",
                request(
                    Some("exec_command"),
                    Some("ls"),
                    serde_json::json!({"command": "ls"}),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "command_execution",
                request(
                    Some("command_execution"),
                    None,
                    serde_json::json!({"command": "ls"}),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "browser navigate must never auto-approve",
                request(
                    Some("braid-browser_navigate"),
                    None,
                    serde_json::json!({"action": "braid-browser_navigate", "url": "https://example.com"}),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "browser act must never auto-approve",
                request(
                    Some("mcp__braid-browser__browser_act"),
                    None,
                    serde_json::json!({"action": "browser_act", "kind": "click"}),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "antigravity call_mcp_tool wrapping agent_team_wait rawInput",
                request(
                    Some("call_mcp_tool"),
                    None,
                    serde_json::json!({
                        "toolCall": {
                            "name": "call_mcp_tool",
                            "rawInput": {
                                "ServerName": "braid-browser",
                                "ToolName": "agent_team_wait",
                                "Arguments": {"worker_id": "w1"}
                            }
                        }
                    }),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "antigravity call_mcp_tool wrapping agent_team_workflow_status args",
                request(
                    Some("call_mcp_tool"),
                    None,
                    serde_json::json!({
                        "toolCall": {
                            "name": "call_mcp_tool",
                            "args": {
                                "ServerName": "braid-browser",
                                "ToolName": "agent_team_workflow_status",
                                "Arguments": {"playbook_run_id": "run1"}
                            }
                        }
                    }),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "antigravity call_mcp_tool wrapping agent_team tool at top level",
                request(
                    Some("call_mcp_tool"),
                    None,
                    serde_json::json!({
                        "ServerName": "braid-browser",
                        "ToolName": "agent_team_spawn",
                        "Arguments": {}
                    }),
                ),
                OrchestratorLeaderToolDecision::AutoApprove,
            ),
            (
                "antigravity call_mcp_tool wrapping browser_act is denied",
                request(
                    Some("call_mcp_tool"),
                    None,
                    serde_json::json!({
                        "toolCall": {
                            "name": "call_mcp_tool",
                            "rawInput": {
                                "ServerName": "braid-browser",
                                "ToolName": "browser_act",
                                "Arguments": {"kind": "click"}
                            }
                        }
                    }),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "antigravity call_mcp_tool wrapping browser_navigate is denied",
                request(
                    Some("call_mcp_tool"),
                    None,
                    serde_json::json!({
                        "toolCall": {
                            "name": "call_mcp_tool",
                            "rawInput": {
                                "ServerName": "braid-browser",
                                "ToolName": "browser_navigate",
                                "Arguments": {"url": "https://example.com"}
                            }
                        }
                    }),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "antigravity call_mcp_tool wrapping unknown tool is denied",
                request(
                    Some("call_mcp_tool"),
                    None,
                    serde_json::json!({
                        "toolCall": {
                            "name": "call_mcp_tool",
                            "rawInput": {
                                "ServerName": "braid-browser",
                                "ToolName": "mystery_tool",
                                "Arguments": {}
                            }
                        }
                    }),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "antigravity call_mcp_tool carrying a command field is denied",
                request(
                    Some("call_mcp_tool"),
                    None,
                    serde_json::json!({
                        "toolCall": {
                            "name": "call_mcp_tool",
                            "rawInput": {
                                "ServerName": "braid-browser",
                                "ToolName": "agent_team_wait",
                                "CommandLine": "rm -rf src"
                            }
                        }
                    }),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "unknown tool",
                request(
                    Some("mystery_tool"),
                    None,
                    serde_json::json!({"action": "mystery_tool"}),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "read carrying a command field is denied",
                request(
                    Some("read"),
                    Some("rm -rf src"),
                    serde_json::json!({"action": "read", "filePath": "src/lib.rs"}),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
            (
                "read carrying a payload command field is denied",
                request(
                    Some("read"),
                    None,
                    serde_json::json!({"action": "read", "command": "rm -rf src"}),
                ),
                OrchestratorLeaderToolDecision::AutoDeny,
            ),
        ];
        for (label, request, expected) in cases {
            assert_eq!(
                evaluate_orchestrator_leader_tool_approval(&request),
                expected,
                "{label}: {request:?}"
            );
        }
    }
}
