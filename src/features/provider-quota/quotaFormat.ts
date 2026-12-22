import type {
  ProviderQuotaSnapshot,
  ProviderQuotasResponse,
  ProviderQuotaWindow,
} from "@braid/protocol-ts";
import type { Translate } from "@/lib/i18n";
import { canonicalQuotaProviderId } from "./types";

/** Remaining percentages below this threshold render in the danger tone. */
export const LOW_QUOTA_THRESHOLD = 15;

/** Remaining percentages below this threshold render in the warning tone. */
export const WARNING_QUOTA_THRESHOLD = 30;

export type QuotaTone = "ok" | "warning" | "danger";

/** Unified quota color tone for the picker and the usage page. */
export function quotaTone(remainingPercent: number): QuotaTone {
  if (remainingPercent < LOW_QUOTA_THRESHOLD) {
    return "danger";
  }
  if (remainingPercent < WARNING_QUOTA_THRESHOLD) {
    return "warning";
  }
  return "ok";
}

/** Wire timestamps may be seconds or milliseconds; normalize both to ms. */
export function timestampToMs(value: number): number {
  return Math.abs(value) < 1e12 ? value * 1000 : value;
}

function clampPercent(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }
  return Math.min(100, Math.max(0, value));
}

export function quotaRemainingPercent(window: ProviderQuotaWindow): number {
  return Math.round(clampPercent(window.remaining_percent));
}

export function quotaUsedPercent(window: ProviderQuotaWindow): number {
  return Math.round(clampPercent(window.used_percent));
}

export function isLowQuota(remainingPercent: number): boolean {
  return remainingPercent < LOW_QUOTA_THRESHOLD;
}

/** Short localized duration for reset, auto-refresh and countdown copy. */
export function formatQuotaDuration(
  totalSeconds: number,
  t: Translate,
): string {
  const seconds = Math.max(0, Math.round(totalSeconds));
  if (seconds >= 86_400) {
    const days = Math.floor(seconds / 86_400);
    const hours = Math.floor((seconds % 86_400) / 3600);
    return t("{days}d {hours}h", { days, hours });
  }
  if (seconds >= 3600) {
    const hours = Math.floor(seconds / 3600);
    const minutes = Math.floor((seconds % 3600) / 60);
    return t("{hours}h {minutes}m", { hours, minutes });
  }
  if (seconds >= 60) {
    const minutes = Math.floor(seconds / 60);
    const remaining = seconds % 60;
    return t("{minutes}m {seconds}s", { minutes, seconds: remaining });
  }
  return t("{seconds}s", { seconds });
}

/** Formats a provider plan for visible labels, capitalizing a lowercase plan. */
export function formatQuotaPlan(plan: string): string {
  const trimmed = plan.trim();
  if (!trimmed) {
    return trimmed;
  }
  return trimmed === trimmed.toLowerCase()
    ? `${trimmed[0]?.toUpperCase() ?? ""}${trimmed.slice(1)}`
    : trimmed;
}

/** Real reported plan label for a provider row: formatted plan or null. */
export function quotaPickerPlanLabel(
  snapshot: ProviderQuotaSnapshot | undefined | null,
): string | null {
  if (!snapshot || snapshot.status === "unsupported") {
    return null;
  }
  const plan = snapshot.plan?.trim();
  return plan ? formatQuotaPlan(plan) : null;
}

/**
 * Stale partial-failure note shown under dimmed cached windows; includes how
 * old the last successful read is when a timestamp exists.
 */
export function quotaStaleNote(
  updatedAt: number | null | undefined,
  nowMs: number,
  t: Translate,
): string {
  if (
    typeof updatedAt !== "number" ||
    !Number.isFinite(updatedAt) ||
    updatedAt <= 0
  ) {
    return t("Last successful read");
  }
  const seconds = Math.max(
    0,
    Math.floor((nowMs - timestampToMs(updatedAt)) / 1000),
  );
  return t("Last successful read: {age}, reusing cached result", {
    age: relativeAge(seconds, t),
  });
}

/** Whether the picker row should show the info details trigger. */
export function quotaPickerHasDetails(
  snapshot: ProviderQuotaSnapshot | null | undefined,
): boolean {
  if (!snapshot || compactQuotaWindows(snapshot).length === 0) {
    return false;
  }
  return (
    snapshot.status === "ready" ||
    (snapshot.status === "error" && Boolean(snapshot.stale))
  );
}

/** One-line stale note for an error row that keeps cached meter windows. */
export function quotaPickerStaleInlineNote(
  updatedAt: number | null | undefined,
  nowMs: number,
  t: Translate,
): string {
  if (
    typeof updatedAt !== "number" ||
    !Number.isFinite(updatedAt) ||
    updatedAt <= 0
  ) {
    return t("Read failed");
  }
  const seconds = Math.max(
    0,
    Math.floor((nowMs - timestampToMs(updatedAt)) / 1000),
  );
  return t("Read failed · cached {age}", { age: relativeAge(seconds, t) });
}

/** Stale warning shown above cached windows in the picker details popup. */
export function quotaStaleWarningCopy(
  updatedAt: number | null | undefined,
  nowMs: number,
  t: Translate,
): string {
  if (
    typeof updatedAt !== "number" ||
    !Number.isFinite(updatedAt) ||
    updatedAt <= 0
  ) {
    return t("Read failed");
  }
  const seconds = Math.max(
    0,
    Math.floor((nowMs - timestampToMs(updatedAt)) / 1000),
  );
  return t(
    "Read failed; using the successful result from {age}. Close and click Refresh quota in the footer to retry.",
    { age: relativeAge(seconds, t) },
  );
}

/** Local clock HH:MM for the next automatic refresh. */
export function formatNextRefreshClock(ms: number): string {
  const date = new Date(ms);
  const hours = String(date.getHours()).padStart(2, "0");
  const minutes = String(date.getMinutes()).padStart(2, "0");
  return `${hours}:${minutes}`;
}

/** Localized window label, with the optional scope label appended. */
export function quotaWindowLabel(
  window: ProviderQuotaWindow,
  t: Translate,
): string {
  const minutes = window.window_minutes;
  let label: string;
  if (minutes === 300) {
    label = t("5-hour window");
  } else if (minutes === 10_080) {
    label = t("Weekly window");
  } else if (minutes === 1440) {
    label = t("Daily window");
  } else {
    label = t("Primary window");
  }
  const scope = window.label?.trim();
  return scope ? t("{window} · {scope}", { window: label, scope }) : label;
}

/** Relative reset copy, falling back to a provider's own reset text. */
export function quotaResetText(
  window: ProviderQuotaWindow,
  nowMs: number,
  t: Translate,
): string | null {
  const resetsAt = window.resets_at;
  if (
    typeof resetsAt === "number" &&
    Number.isFinite(resetsAt) &&
    resetsAt > 0
  ) {
    const diffMs = timestampToMs(resetsAt) - nowMs;
    if (diffMs <= 0) {
      return t("Resetting soon");
    }
    return t("Resets in {duration}", {
      duration: formatQuotaDuration(Math.ceil(diffMs / 1000), t),
    });
  }
  const fallback = window.reset_text?.trim();
  return fallback && fallback.length > 0 ? fallback : null;
}

export function formatRemainingPercent(
  window: ProviderQuotaWindow,
  t: Translate,
): string {
  return t("Remaining {percent}%", {
    percent: quotaRemainingPercent(window),
  });
}

export function formatUsedPercent(
  window: ProviderQuotaWindow,
  t: Translate,
): string {
  return t("Used {percent}%", { percent: quotaUsedPercent(window) });
}

export function formatUsedWithReset(
  window: ProviderQuotaWindow,
  nowMs: number,
  t: Translate,
): string {
  const used = formatUsedPercent(window, t);
  const reset = quotaResetText(window, nowMs, t);
  return reset ? t("{used} · {reset}", { used, reset }) : used;
}

function relativeAge(seconds: number, t: Translate): string {
  if (seconds < 60) {
    return t("just now");
  }
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) {
    return t("{minutes} min ago", { minutes });
  }
  const hours = Math.floor(minutes / 60);
  if (hours < 24) {
    return t("{hours} h ago", { hours });
  }
  return t("{days} d ago", { days: Math.floor(hours / 24) });
}

export function quotaUpdatedAge(
  updatedAt: number | null | undefined,
  nowMs: number,
  t: Translate,
): string | null {
  if (
    typeof updatedAt !== "number" ||
    !Number.isFinite(updatedAt) ||
    updatedAt <= 0
  ) {
    return null;
  }
  const seconds = Math.max(
    0,
    Math.floor((nowMs - timestampToMs(updatedAt)) / 1000),
  );
  if (seconds < 60) {
    return t("Updated just now");
  }
  return t("Updated {age}", { age: relativeAge(seconds, t) });
}

export function quotaLastUpdatedAge(
  updatedAt: number | null | undefined,
  nowMs: number,
  t: Translate,
): string | null {
  if (
    typeof updatedAt !== "number" ||
    !Number.isFinite(updatedAt) ||
    updatedAt <= 0
  ) {
    return null;
  }
  const seconds = Math.max(
    0,
    Math.floor((nowMs - timestampToMs(updatedAt)) / 1000),
  );
  if (seconds < 60) {
    return t("Last updated just now");
  }
  return t("Last updated {age}", { age: relativeAge(seconds, t) });
}

export function quotaLastAttemptAge(
  lastAttemptAt: number | null | undefined,
  nowMs: number,
  t: Translate,
): string | null {
  if (
    typeof lastAttemptAt !== "number" ||
    !Number.isFinite(lastAttemptAt) ||
    lastAttemptAt <= 0
  ) {
    return null;
  }
  const seconds = Math.max(
    0,
    Math.floor((nowMs - timestampToMs(lastAttemptAt)) / 1000),
  );
  if (seconds < 60) {
    return t("Last attempt just now");
  }
  return t("Last attempt {age}", { age: relativeAge(seconds, t) });
}

function compactWindowPart(
  minutes: number | null,
  percent: number,
  t: Translate,
): string {
  if (minutes === 300) {
    return t("5h {percent}%", { percent });
  }
  if (minutes === 1440) {
    return t("Daily {percent}%", { percent });
  }
  if (minutes === 10_080) {
    return t("Weekly {percent}%", { percent });
  }
  if (minutes !== null && minutes > 0) {
    if (minutes % 60 === 0) {
      return t("{hours}h {percent}%", { hours: minutes / 60, percent });
    }
    return t("{minutes}m {percent}%", { minutes, percent });
  }
  return t("Primary {percent}%", { percent });
}

/** Compact localized window label for the picker meter cells. */
export function compactQuotaWindowLabel(
  minutes: number | null,
  t: Translate,
): string {
  if (minutes === 300) {
    return t("5h");
  }
  if (minutes === 1440) {
    return t("Daily");
  }
  if (minutes === 10_080) {
    return t("Weekly");
  }
  if (minutes !== null && minutes > 0) {
    if (minutes % 60 === 0) {
      return t("{hours}h window", { hours: minutes / 60 });
    }
    return t("{minutes}m window", { minutes });
  }
  return t("Primary");
}

export type CompactQuotaSummary = {
  summary: string;
  tone: QuotaTone;
  low: boolean;
};

export type CompactQuotaWindow = {
  minutes: number | null;
  remaining: number;
  displayPercent: number;
  tone: QuotaTone;
};

function isGeminiGroup(group: ProviderQuotaSnapshot["groups"][number]) {
  return (
    group.name.toLowerCase().includes("gemini") ||
    group.id.toLowerCase().includes("gemini")
  );
}

/**
 * Minimum remaining percent per window length, ordered shortest first so the
 * 5-hour window leads the weekly window. Non-Antigravity snapshots merge every
 * readable group; Antigravity narrows to its Gemini group when one exists.
 */
export function compactQuotaWindows(
  snapshot: ProviderQuotaSnapshot,
): CompactQuotaWindow[] {
  const readableGroups = snapshot.groups.filter((group) =>
    group.windows.some((window) => Number.isFinite(window.remaining_percent)),
  );
  let selectedGroups = readableGroups;
  if (canonicalQuotaProviderId(snapshot.provider_id) === "antigravity") {
    const geminiGroup = snapshot.groups.find(isGeminiGroup);
    selectedGroups = geminiGroup ? [geminiGroup] : readableGroups;
  }
  const byWindow = new Map<
    string,
    { minutes: number | null; remaining: number }
  >();
  for (const group of selectedGroups) {
    for (const window of group.windows) {
      if (!Number.isFinite(window.remaining_percent)) {
        continue;
      }
      const minutes =
        typeof window.window_minutes === "number" &&
        Number.isFinite(window.window_minutes)
          ? window.window_minutes
          : null;
      const key = minutes === null ? "primary" : String(minutes);
      const remaining = clampPercent(window.remaining_percent);
      const existing = byWindow.get(key);
      if (!existing || remaining < existing.remaining) {
        byWindow.set(key, { minutes, remaining });
      }
    }
  }
  const entries = [...byWindow.values()].sort((left, right) => {
    if (left.minutes === right.minutes) {
      return 0;
    }
    if (left.minutes === null) {
      return 1;
    }
    if (right.minutes === null) {
      return -1;
    }
    return left.minutes - right.minutes;
  });
  return entries.map((entry) => ({
    minutes: entry.minutes,
    remaining: entry.remaining,
    displayPercent: Math.round(entry.remaining),
    tone: quotaTone(entry.remaining),
  }));
}

export function compactQuotaSummary(
  snapshot: ProviderQuotaSnapshot,
  t: Translate,
): CompactQuotaSummary | null {
  const windows = compactQuotaWindows(snapshot);
  if (windows.length === 0) {
    return null;
  }
  let tone: QuotaTone = "ok";
  const parts: string[] = [];
  for (const window of windows) {
    if (window.tone === "danger") {
      tone = "danger";
    } else if (window.tone === "warning" && tone === "ok") {
      tone = "warning";
    }
    parts.push(compactWindowPart(window.minutes, window.displayPercent, t));
  }
  return { summary: parts.join(" · "), tone, low: tone === "danger" };
}

/** Short status copy used inside the compact composer picker rows. */
export function compactStatusCopy(
  snapshot: ProviderQuotaSnapshot,
  t: Translate,
): string {
  switch (snapshot.status) {
    case "api_key_only":
      return canonicalQuotaProviderId(snapshot.provider_id) === "codex"
        ? t("ChatGPT sign-in required")
        : t("API key only");
    case "auth_required":
      return t("Not signed in");
    case "not_installed":
      return t("CLI not detected");
    case "unsupported":
      return t("No official plan quota");
    case "error":
      return t("Read failed");
    case "ready": {
      const summary = compactQuotaSummary(snapshot, t);
      return summary ? summary.summary : t("Ready");
    }
    default:
      return t("Quota unavailable");
  }
}

/** Earliest next automatic refresh timestamp, normalized to milliseconds. */
export function nextAutoRefreshAt(
  response: ProviderQuotasResponse,
): number | null {
  let next: number | null = null;
  for (const snapshot of response.snapshots) {
    const at = snapshot.next_refresh_at;
    if (typeof at !== "number" || !Number.isFinite(at) || at <= 0) {
      continue;
    }
    const ms = timestampToMs(at);
    if (next === null || ms < next) {
      next = ms;
    }
  }
  return next;
}

export function snapshotHasWindows(snapshot: ProviderQuotaSnapshot): boolean {
  return snapshot.groups.some((group) => group.windows.length > 0);
}

export type QuotaStatusCopy = {
  title: string;
  detail: string;
  hint: string | null;
};

/** Localized reason and guidance panel copy for one snapshot status. */
export function quotaStatusCopy(
  snapshot: ProviderQuotaSnapshot,
  t: Translate,
): QuotaStatusCopy {
  const provider = canonicalQuotaProviderId(snapshot.provider_id);
  switch (snapshot.status) {
    case "ready":
      return {
        title: t("Ready"),
        detail: "",
        hint: null,
      };
    case "api_key_only": {
      if (provider === "claude") {
        return {
          title: t("Currently using API key"),
          detail: t(
            "Only estimated cost is available; there are no 5-hour or weekly official windows. Sign in with a Claude subscription account to read plan quota.",
          ),
          hint: t(
            "Sign in with a Claude subscription account to read official 5-hour and weekly windows.",
          ),
        };
      }
      if (provider === "codex") {
        return {
          title: t("ChatGPT sign-in required"),
          detail: t(
            "account/rateLimits/read returned a ChatGPT authentication required error, so rate limits cannot be read.",
          ),
          hint: t(
            "Sign in with ChatGPT in the Codex CLI so account/rateLimits/read can return rate limits.",
          ),
        };
      }
      return {
        title: t("Currently using API key"),
        detail: t(
          "This CLI is using an API key. Only API billing is available; sign in with a subscription account to read official plan quota.",
        ),
        hint: t(
          "Sign in with a subscription account in the local CLI to read official plan quota.",
        ),
      };
    }
    case "auth_required": {
      if (provider === "antigravity") {
        return {
          title: t("Not signed in"),
          detail: t(
            "The agy CLI is missing credentials; sign in and store agy credentials before reading plan quota.",
          ),
          hint: t("Run the agy CLI sign-in flow to create local credentials."),
        };
      }
      return {
        title: t("Not signed in"),
        detail: t(
          "The local CLI has no signed-in account, so official plan quota cannot be read.",
        ),
        hint: t("Sign in through the local CLI to read official plan quota."),
      };
    }
    case "not_installed":
      return {
        title: t("Local CLI not detected"),
        detail: t(
          "The local CLI for this provider was not found on this host.",
        ),
        hint: t(
          "Check the local install and sign-in for this CLI, then refresh.",
        ),
      };
    case "unsupported":
      return {
        title: t("No official plan quota"),
        detail: t(
          "This provider does not expose an official plan quota command; only API or Zen billing is available separately.",
        ),
        hint: null,
      };
    case "error": {
      const base = t("Reading official plan quota from the local CLI failed.");
      const message = snapshot.message?.trim();
      return {
        title: t("Read failed"),
        detail: message
          ? t("{detail} Backend message: {message}", {
              detail: base,
              message,
            })
          : base,
        hint: t("Inspect the local CLI and try again."),
      };
    }
    default:
      return {
        title: t("Status unknown"),
        detail: t("The quota snapshot reported an unknown status."),
        hint: null,
      };
  }
}

/** Static provider-specific explanation of the fields the quota read parses. */
export function quotaFieldNotes(
  snapshot: ProviderQuotaSnapshot,
  t: Translate,
): string[] {
  const provider = canonicalQuotaProviderId(snapshot.provider_id);
  switch (provider) {
    case "claude":
      return [
        t(
          "Claude result text uses Current session for the 5-hour window and Current week for the weekly window; remaining is 100 minus used.",
        ),
        t(
          "The local /usage slash command is read locally and does not send a model request.",
        ),
      ];
    case "codex":
      return [
        t(
          "Codex rateLimits.primary and rateLimits.secondary are RateLimitWindow values with usedPercent, windowDurationMins and resetsAt; 300 minutes is the 5-hour window and 10080 minutes is the weekly window.",
        ),
        t("Remaining quota is 100 minus usedPercent."),
      ];
    case "antigravity":
      return [
        t(
          "Antigravity reads command.data.groups[].buckets[] with window (weekly or 5h), remaining_fraction and reset_time; remaining is round(remaining_fraction * 100), and group names are shown as returned.",
        ),
      ];
    case "opencode":
      return [
        t(
          "The OpenCode CLI only exposes stats and local usage, with no official plan quota command.",
        ),
      ];
    default:
      return [];
  }
}

/** Localized status line shown in the details modal header. */
export function quotaDetailsStatus(
  snapshot: ProviderQuotaSnapshot,
  t: Translate,
): string {
  switch (snapshot.status) {
    case "ready":
      return t("Read succeeded");
    case "error":
      return t("Read failed");
    default:
      return quotaStatusCopy(snapshot, t).title;
  }
}

export function quotaStatusBadgeLabel(
  snapshot: ProviderQuotaSnapshot,
  t: Translate,
): string {
  switch (snapshot.status) {
    case "ready":
      return snapshot.stale ? t("Stale") : t("Normal");
    case "api_key_only":
      return t("API key");
    case "auth_required":
      return t("Not signed in");
    case "not_installed":
      return t("Not installed");
    case "unsupported":
      return t("Unsupported");
    case "error":
      return t("Error");
    default:
      return t("Unknown");
  }
}
