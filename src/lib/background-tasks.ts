import type {
  BackgroundTaskClass,
  BackgroundTaskKind,
  BackgroundTaskSource,
  BackgroundTaskSummary,
  BackgroundTaskWakePolicy,
} from "@braid/protocol-ts";
import { type Translate, translate } from "@/lib/i18n";

const englishT: Translate = (source, vars) => translate("en", source, vars);

const CLASS_LABEL: Record<BackgroundTaskClass, string> = {
  service: "Service",
  task: "Task",
  host_service: "Host service",
  unknown: "Task",
};

const WAKE_POLICY_LABEL: Record<BackgroundTaskWakePolicy, string> = {
  never: "Never",
  notify_only: "Notify only",
  on_completion: "On completion",
  on_failure: "On failure",
  unknown: "Unknown",
};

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
  host_service: "Host service",
  unknown: "Unknown source",
};

/** Friendly label for a background task kind when no host badge is supplied. */
export function backgroundTaskKindLabel(
  kind: BackgroundTaskKind,
  t: Translate = englishT,
): string {
  return t(KIND_LABEL[kind] ?? KIND_LABEL.unknown);
}

/** Short category tag shown beside a background task. */
export function backgroundTaskCategoryLabel(
  task: Pick<BackgroundTaskSummary, "badge" | "kind">,
  t: Translate = englishT,
): string {
  const badge = task.badge?.trim();
  return badge ? badge : backgroundTaskKindLabel(task.kind, t);
}

/** Display label and badge tone for a background task lifecycle state. */
export function backgroundTaskStatusSummary(
  task: Pick<BackgroundTaskSummary, "status" | "exit_code">,
  t: Translate = englishT,
): {
  label: string;
  tone: "info" | "success" | "danger" | "neutral";
} {
  switch (task.status) {
    case "running":
      return { label: t("Running"), tone: "info" };
    case "completed":
      return {
        label:
          task.exit_code != null
            ? t("Completed · exit {code}", { code: task.exit_code })
            : t("Completed"),
        tone: "success",
      };
    case "failed":
      return {
        label:
          task.exit_code != null
            ? t("Failed · exit {code}", { code: task.exit_code })
            : t("Failed"),
        tone: "danger",
      };
    case "cancelled":
      return { label: t("Cancelled"), tone: "neutral" };
    default:
      return { label: t("Unknown"), tone: "neutral" };
  }
}

/** Friendly label of the host surface that observed the task. */
export function backgroundTaskSourceLabel(
  source: BackgroundTaskSource,
  t: Translate = englishT,
): string {
  return t(SOURCE_LABEL[source] ?? SOURCE_LABEL.unknown);
}

/** Friendly label for the task's class. */
export function backgroundTaskClassName(
  cls: BackgroundTaskClass,
  t: Translate = englishT,
): string {
  return t(CLASS_LABEL[cls] ?? CLASS_LABEL.unknown);
}

/** Friendly label for the task's cross-turn wake policy. */
export function backgroundTaskWakePolicyLabel(
  policy: BackgroundTaskWakePolicy,
  t: Translate = englishT,
): string {
  return t(WAKE_POLICY_LABEL[policy] ?? WAKE_POLICY_LABEL.unknown);
}

/** Whether a task represents a host-managed service rather than session work. */
export function isHostServiceTask(
  task: Pick<BackgroundTaskSummary, "class" | "source">,
): boolean {
  return task.class === "host_service" || task.source === "host_service";
}
