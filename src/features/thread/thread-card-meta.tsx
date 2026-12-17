import { NO_PROJECT_ID } from "@braid/client-runtime";
import type {
  Activity,
  ProviderSummary,
  ThreadStatus,
} from "@braid/protocol-ts";
import { Folder } from "lucide-react";
import type { ComponentProps } from "react";
import type { Translate } from "@/lib/i18n";
import { providerFallbackName } from "@/lib/providers";
import { cn } from "@/lib/utils";

/**
 * Curated dark-theme project badge palettes in OKLCH so every project keeps a
 * distinct, legible two-letter monogram matching the sidebar's dark surfaces.
 */
const PROJECT_BADGE_PALETTE = [
  "bg-[oklch(0.57_0.19_15)] text-[oklch(0.98_0.01_15)]",
  "bg-[oklch(0.56_0.16_255)] text-[oklch(0.98_0.01_255)]",
  "bg-[oklch(0.55_0.15_160)] text-[oklch(0.98_0.01_160)]",
  "bg-[oklch(0.59_0.16_58)] text-[oklch(0.98_0.01_58)]",
  "bg-[oklch(0.56_0.17_305)] text-[oklch(0.98_0.01_305)]",
  "bg-[oklch(0.55_0.14_205)] text-[oklch(0.98_0.01_205)]",
  "bg-[oklch(0.57_0.18_345)] text-[oklch(0.98_0.01_345)]",
  "bg-[oklch(0.55_0.14_130)] text-[oklch(0.98_0.01_130)]",
] as const;

const THREAD_STATUS_LABELS: Record<ThreadStatus, string> = {
  idle: "Idle",
  preparing: "Preparing",
  working: "Working",
  waiting_approval: "Waiting approval",
  auth_required: "Authentication required",
  interrupted: "Interrupted",
  error: "Error",
  unknown: "Unknown",
};

/** Stable FNV-1a hash so one project always maps to the same badge colour. */
function hashString(value: string): number {
  let hash = 2166136261;
  for (let index = 0; index < value.length; index += 1) {
    hash ^= value.charCodeAt(index);
    hash = Math.imul(hash, 16777619);
  }
  return hash >>> 0;
}

/**
 * Compact monogram for a project badge: two initials from hyphen/space/camel
 * segments (e.g. `t3-ui-demo` -> `TU`), or a single character for CJK names.
 */
export function projectMonogram(projectName: string): string {
  const trimmed = projectName.trim();
  if (!trimmed) {
    return "?";
  }
  const firstChar = Array.from(trimmed)[0] ?? "?";
  if (/[\u4e00-\u9fff\u3040-\u30ff\uac00-\ud7af]/.test(firstChar)) {
    return firstChar;
  }
  const segments = trimmed
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .split(/[^a-zA-Z0-9]+/)
    .filter(Boolean);
  if (segments.length >= 2) {
    const first = segments[0]?.[0] ?? "";
    const second = segments[1]?.[0] ?? "";
    const pair = `${first}${second}`.toUpperCase();
    if (pair.length === 2) {
      return pair;
    }
  }
  const alnum = trimmed.replace(/[^a-zA-Z0-9]/g, "");
  if (alnum.length >= 2) {
    return alnum.slice(0, 2).toUpperCase();
  }
  return Array.from(trimmed).slice(0, 2).join("").toUpperCase();
}

/** Stable colour class for a project's square badge. */
export function projectBadgeTone(
  projectId: string,
  projectName: string,
): string {
  const key = projectName.trim() || projectId;
  return (
    PROJECT_BADGE_PALETTE[hashString(key) % PROJECT_BADGE_PALETTE.length] ??
    PROJECT_BADGE_PALETTE[0]
  );
}

/**
 * The one dashed folder that marks the hidden No Project scratch space on every
 * surface: a 16px badge, a picker row, the composer control and a search result.
 * The dash pattern and stroke are stronger than lucide's defaults because at
 * 16px a 2px stroke with a 3 2 dash reads as a faint grey edge.
 */
export function ScratchProjectIcon({
  className,
  ...props
}: ComponentProps<typeof Folder>) {
  return (
    <Folder
      aria-hidden="true"
      data-scratch="true"
      strokeWidth={2.25}
      strokeDasharray="4 3"
      className={cn("size-4 shrink-0 text-foreground/80", className)}
      {...props}
    />
  );
}

/**
 * Compact square project badge shared by sidebar cards and hover previews. The
 * hidden No Project space renders `ScratchProjectIcon` instead of a monogram so
 * the scratch space never claims a project identity.
 */
export function ProjectBadge({
  projectId,
  projectName,
  className,
}: {
  projectId: string;
  projectName: string;
  className?: string;
}) {
  if (projectId === NO_PROJECT_ID) {
    return (
      <ScratchProjectIcon
        className={className}
        data-project-badge={projectId}
      />
    );
  }
  return (
    <span
      aria-hidden="true"
      data-project-badge={projectId}
      className={cn(
        "inline-flex size-4 shrink-0 items-center justify-center rounded-[4px] text-[9px] font-semibold tracking-tight select-none",
        projectBadgeTone(projectId, projectName),
        className,
      )}
    >
      {projectMonogram(projectName)}
    </span>
  );
}

/** Human-readable status text for one thread status. */
export function threadStatusLabel(status: ThreadStatus, t?: Translate): string {
  const label = THREAD_STATUS_LABELS[status] ?? THREAD_STATUS_LABELS.unknown;
  return t ? t(label) : label;
}

/** Display name for a provider, preferring the host catalog over fallbacks. */
export function providerDisplayName(
  providerId: string,
  providers?: readonly ProviderSummary[],
): string {
  const catalogName = providers
    ?.find((provider) => provider.provider_id === providerId)
    ?.display_name?.trim();
  return catalogName || providerFallbackName(providerId);
}

function capitalizeEffort(value: string): string {
  return value.charAt(0).toUpperCase() + value.slice(1);
}

/**
 * Formats only the model display name for hover metadata, preferring the host
 * catalog's display name and falling back to a trimmed model id or provider name.
 */
export function formatThreadModelName(
  providerId: string,
  modelId: string,
  providers?: readonly ProviderSummary[],
  t?: Translate,
): string {
  const provider = providers?.find((item) => item.provider_id === providerId);
  const matchedModel = provider?.models.find(
    (model) => model.model_id === modelId,
  );
  let label = matchedModel?.display_name?.trim() || modelId.trim();
  if (!matchedModel && label) {
    const slashIndex = label.indexOf("/");
    if (slashIndex > 0) {
      const prefix = label.slice(0, slashIndex).toLowerCase();
      const rest = label.slice(slashIndex + 1).trim();
      if (
        rest &&
        (prefix === providerId.toLowerCase() ||
          prefix === "codex" ||
          prefix === "claude" ||
          prefix === "opencode" ||
          prefix === "antigravity")
      ) {
        label =
          rest === "default"
            ? t
              ? t("{provider} Default", {
                  provider: providerDisplayName(providerId, providers),
                })
              : `${providerDisplayName(providerId, providers)} Default`
            : rest;
      }
    }
  }
  if (!label) {
    label = providerDisplayName(providerId, providers);
  }
  return label;
}

/**
 * Formats the reasoning effort shown on its own row in the hover detail card.
 * Prefers the thread's explicit effort, falls back to the catalog model's
 * default effort when declared, and otherwise renders `Default`.
 */
export function formatThreadReasoningEffort(
  providerId: string,
  modelId: string,
  reasoningEffort: string | null | undefined,
  providers?: readonly ProviderSummary[],
  t?: Translate,
): string {
  const label = (value: string) => {
    const capitalized = capitalizeEffort(value);
    return t ? t(capitalized) : capitalized;
  };
  const explicit = reasoningEffort?.trim();
  if (explicit) {
    return label(explicit);
  }
  const provider = providers?.find((item) => item.provider_id === providerId);
  const matchedModel = provider?.models.find(
    (model) => model.model_id === modelId,
  );
  const modelDefault = matchedModel?.default_reasoning_effort?.trim();
  if (modelDefault) {
    return label(modelDefault);
  }
  return t ? t("Default") : "Default";
}

/**
 * Formats the model shown in the hover detail card, preferring the host
 * catalog's display name and falling back to a trimmed model id.
 */
export function formatThreadModelLabel(
  providerId: string,
  modelId: string,
  reasoningEffort: string | null | undefined,
  providers?: readonly ProviderSummary[],
  t?: Translate,
): string {
  const label = formatThreadModelName(providerId, modelId, providers, t);
  const effort = reasoningEffort?.trim();
  if (effort && !label.toLowerCase().includes(effort.toLowerCase())) {
    return `${label} · ${effort}`;
  }
  return label;
}

/**
 * Returns the previous provider id from the latest handoff activity of a
 * thread, or `null` when no handoff has been observed for this thread.
 */
export function extractHandoffFromProvider(
  activities: readonly Activity[] | undefined,
): string | null {
  if (!activities || activities.length === 0) {
    return null;
  }
  for (let index = activities.length - 1; index >= 0; index -= 1) {
    const activity = activities[index];
    if (activity?.kind !== "handoff") {
      continue;
    }
    const payload =
      typeof activity.payload === "object" && activity.payload !== null
        ? (activity.payload as Record<string, unknown>)
        : null;
    const previous = payload?.previous_provider;
    if (typeof previous === "string" && previous.trim()) {
      return previous.trim();
    }
  }
  return null;
}
