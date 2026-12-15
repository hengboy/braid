import type {
  BackgroundTaskKind,
  BackgroundTaskSource,
  BackgroundTaskSummary,
} from "@braid/protocol-ts";

const KIND_LABEL: Record<BackgroundTaskKind, string> = {
  cli_delegation: "CLI delegation",
  script: "Script",
  verification: "Verification",
  provider_job: "Provider job",
  long_running_command: "Long-running command",
  local_service: "Local service",
  unknown: "Task",
};

const SOURCE_LABEL: Record<BackgroundTaskSource, string> = {
  provider_tool: "Provider tool",
  provider_job: "Provider job",
  unknown: "Unknown source",
};

/** Friendly label for a background task kind when no host badge is supplied. */
export function backgroundTaskKindLabel(kind: BackgroundTaskKind): string {
  return KIND_LABEL[kind] ?? KIND_LABEL.unknown;
}

/** Short category tag shown beside a background task. */
export function backgroundTaskCategoryLabel(
  task: Pick<BackgroundTaskSummary, "badge" | "kind">,
): string {
  const badge = task.badge?.trim();
  return badge ? badge : backgroundTaskKindLabel(task.kind);
}

/** Display label and badge tone for a background task lifecycle state. */
export function backgroundTaskStatusSummary(
  task: Pick<BackgroundTaskSummary, "status" | "exit_code">,
): {
  label: string;
  tone: "info" | "success" | "danger" | "neutral";
} {
  switch (task.status) {
    case "running":
      return { label: "Running", tone: "info" };
    case "completed":
      return {
        label:
          task.exit_code != null
            ? `Completed · exit ${task.exit_code}`
            : "Completed",
        tone: "success",
      };
    case "failed":
      return {
        label:
          task.exit_code != null ? `Failed · exit ${task.exit_code}` : "Failed",
        tone: "danger",
      };
    case "cancelled":
      return { label: "Cancelled", tone: "neutral" };
    default:
      return { label: "Unknown", tone: "neutral" };
  }
}

/** Friendly label of the host surface that observed the task. */
export function backgroundTaskSourceLabel(
  source: BackgroundTaskSource,
): string {
  return SOURCE_LABEL[source] ?? SOURCE_LABEL.unknown;
}
