import type { PermissionMode } from "@braid/protocol-ts";
import {
  Lock,
  type LucideIcon,
  PenLine,
  Shield,
  ShieldOff,
} from "lucide-react";
import type { Translate } from "@/lib/i18n";

/** A permission mode a provider can actually honour; `unknown` is excluded. */
export type SupportedPermissionMode = Exclude<PermissionMode, "unknown">;

/** One selectable permission mode with its fixed copy and decorative icon. */
export type PermissionModeOption = {
  value: SupportedPermissionMode;
  label: string;
  description: string;
  icon: LucideIcon;
};

/**
 * The single permission-mode table. Order is the display order and also the
 * order the derived lists keep, so a provider's declaration never reorders it.
 */
export const PERMISSION_MODE_OPTIONS: readonly PermissionModeOption[] = [
  {
    value: "supervised",
    label: "Supervised",
    description: "Ask before every tool action.",
    icon: Lock,
  },
  {
    value: "auto_accept_edits",
    label: "Auto-Accept Edits",
    description: "Allow file edits without asking.",
    icon: PenLine,
  },
  {
    value: "auto",
    label: "Auto",
    description:
      "Allow tool actions without asking, with workspace safeguards.",
    icon: Shield,
  },
  {
    value: "full_access",
    label: "Full Access",
    description: "Skip all permission checks.",
    icon: ShieldOff,
  },
] as const;

/**
 * Modes an older peer without a `permission_modes` declaration is assumed to
 * honour. The same pair is the fallback when filtering leaves nothing, so an
 * unusable declaration never produces an empty control.
 */
const FALLBACK_PERMISSION_MODES: readonly SupportedPermissionMode[] = [
  "supervised",
  "full_access",
];

/** Whether a raw mode string is one of the four modes this client knows. */
export function isSupportedPermissionMode(
  value: string,
): value is SupportedPermissionMode {
  return PERMISSION_MODE_OPTIONS.some((option) => option.value === value);
}

/**
 * Derives the supported modes from a provider's `permission_modes` declaration:
 * table order, unrecognized strings dropped, and an absent, empty or fully
 * unrecognized declaration treated as Supervised plus Full Access.
 */
export function supportedPermissionModes(
  declared: readonly string[] | null | undefined,
): SupportedPermissionMode[] {
  if (declared === null || declared === undefined || declared.length === 0) {
    return [...FALLBACK_PERMISSION_MODES];
  }
  const supported = PERMISSION_MODE_OPTIONS.filter((option) =>
    declared.includes(option.value),
  ).map((option) => option.value);
  return supported.length > 0 ? supported : [...FALLBACK_PERMISSION_MODES];
}

/**
 * Maps a stored or requested mode to one the active provider supports,
 * degrading to Supervised instead of forwarding an unsupported mode.
 */
export function normalizePermissionMode(
  requested: PermissionMode | null | undefined,
  supported: readonly SupportedPermissionMode[],
): SupportedPermissionMode {
  return supported.find((mode) => mode === requested) ?? "supervised";
}

/** Looks one mode's fixed copy up by value. */
export function permissionModeOption(
  value: SupportedPermissionMode,
): PermissionModeOption {
  return (
    PERMISSION_MODE_OPTIONS.find((option) => option.value === value) ??
    PERMISSION_MODE_OPTIONS[0]
  );
}

/**
 * Why one mode is unavailable for the active provider, or `null` when the
 * provider honours it. The caller renders the reason beside the slot so a
 * focusable disabled segment still explains itself.
 */
export function permissionModeDisabledReason(
  value: SupportedPermissionMode,
  supported: readonly SupportedPermissionMode[],
  t?: Translate,
): string | null {
  if (supported.includes(value)) {
    return null;
  }
  const label = permissionModeOption(value).label;
  return t
    ? t("This agent does not offer {mode}.", { mode: t(label) })
    : `This agent does not offer ${label}.`;
}
